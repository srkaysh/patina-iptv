//! The info card (logo, number and name, stream badges, program, its one
//! time line, next program, and where the host reports its display the
//! stream's frame rate beside the display's refresh rate) and the compact banner a channel change
//! shows (number and name, program, progress). The time line is the
//! program's progress live and the seek bar in a replay
//! (`iptv_presentation::panels::Line`): the card owns it, nothing else draws one.
//! A game (Sports) adds to both: the matchup as the title, its state, the
//! channel and how sure Patina is that it shows the game.

use iptv_core::guide::{Airing, Listing, Program};
use iptv_core::sports::leagues::GameNoun;
use iptv_presentation::panels::Line;
use iptv_presentation::player_info::{StreamFormat, badges, minutes_left, rates};
use nsh_core::prelude::*;

use super::WHITE;
use crate::kit::clock::{clock, hms};
use crate::kit::content_image::no_logo;
use crate::kit::facts::Kit;
use crate::kit::fonts::{OSD_BADGE, OSD_DETAIL, OSD_TEXT, OSD_TITLE};
use crate::stores::panels::{PanelGame, PanelsStore};
use crate::theme::{RADIUS, RADIUS_LARGE, RESTING_ALPHA, TEXT_SECONDARY_ALPHA};
use crate::{Playback, tint};
use iptv_presentation::sports::watching::{GameState, Sure};

const LOGO_W: f32 = 112.0;
const LOGO_H: f32 = 63.0;

fn secondary() -> Rgba {
    tint(WHITE, TEXT_SECONDARY_ALPHA)
}

/// The group the playing channel is in (groups start in ascending order).
pub(super) fn group_of(store: PanelsStore, channel: usize) -> String {
    let s = (store.hooks().catalog)();
    iptv_core::lists::group_of(&*s, channel).map_or_else(String::new, |g| {
        crate::kit::listing_labels::group(s.group_label(g))
    })
}

/// The channel's logo address (imported channels with an http(s) logo).
fn logo(store: PanelsStore, channel: usize) -> Option<String> {
    crate::kit::content_image::channel_logo(&*(store.hooks().catalog)(), channel)
}

/// The program on screen: live now, or the replayed one.
fn program(store: PanelsStore) -> (usize, Program) {
    let hooks = store.hooks();
    (hooks.guide_data)();
    // A zap waiting to tune: the channel it goes to, on air now.
    if let Some(channel) = (hooks.pending_channel)() {
        let now = (hooks.focus_now)();
        return (channel, (hooks.catalog)().program_at(channel, now));
    }
    let channel = (hooks.playing_channel)().unwrap_or(0);
    let program =
        (hooks.playback_kind)().program(&*(hooks.catalog)(), channel, || (hooks.focus_now)());
    (channel, program)
}

fn current_listing(store: PanelsStore) -> Option<Listing> {
    let hooks = store.hooks();
    let (channel, cell) = program(store);
    let playback = if (hooks.pending_channel)().is_some() {
        Playback::Live
    } else {
        (hooks.playback_kind)()
    };
    playback.listing(&*(hooks.catalog)(), channel, cell)
}

/// How far the program on screen is, 0–1: where the archive plays (or
/// the seek being chosen), else now in the live program.
fn progress(store: PanelsStore) -> f32 {
    let hooks = store.hooks();
    if let Some((at, length)) = (hooks.seek_elapsed)() {
        return if length > 0 {
            at as f32 / length as f32
        } else {
            0.0
        };
    }
    let (_, p) = program(store);
    let now = (hooks.focus_now)();
    if p.airing(now) == Airing::Live {
        p.progress(now)
    } else {
        0.0
    }
}

/// The one time line's kind now.
fn line_kind(store: PanelsStore) -> Line {
    let hooks = store.hooks();
    let replay = (hooks.replay_controls)();
    store
        .panels_snapshot()
        .line(replay)
        .unwrap_or(if replay { Line::Seek } else { Line::Progress })
}

/// Its ends: live, the program's times and the minutes left; in a
/// replay, the position (⇢ while a seek is chosen) and the length.
fn ends(store: PanelsStore) -> (String, String) {
    let hooks = store.hooks();
    match (line_kind(store), (hooks.seek_elapsed)()) {
        (Line::Seek, Some((at, length))) => {
            let seeking = if (hooks.seek_target_active)() {
                "⇢ "
            } else {
                ""
            };
            (
                format!("{seeking}{}", hms(at)),
                if length > 0 {
                    hms(length)
                } else {
                    "–:––".into()
                },
            )
        }
        _ => {
            let (_, p) = program(store);
            let at = (hooks.focus_now)();
            let left =
                minutes_left(crate::kit::i18n::language(), p.start, p.end, at).unwrap_or_default();
            (format!("{}–{}", clock(p.start), clock(p.end)), left)
        }
    }
}

/// The time line: a track with the program's progress; a replay's seek
/// bar has a dot where it plays.
pub(super) fn time_line(store: PanelsStore, kit: Kit) -> View {
    let accent = move || kit.with_theme(|t| rgb(t.accent.light));
    let dot = move || line_kind(store) == Line::Seek;
    view()
        .test_id("player-time-line")
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .child(
            text(move || ends(store).0)
                .text_size(px(OSD_DETAIL))
                .text_color(rgb(WHITE)),
        )
        .child(
            view()
                .flex_1()
                .h(px(12.0))
                .justify_center()
                .child(
                    view()
                        .h(px(4.0))
                        .rounded(px(2.0))
                        .bg(tint(WHITE, RESTING_ALPHA * 2))
                        .child(
                            view()
                                .h_full()
                                .rounded(px(2.0))
                                .w(move || percentage(progress(store)))
                                .bg(accent),
                        ),
                )
                .child(
                    view()
                        .absolute()
                        .top(px(0.0))
                        .left(move || percentage(progress(store)))
                        .ml(px(-6.0))
                        .w(px(12.0))
                        .h(px(12.0))
                        .rounded(px(6.0))
                        .bg(rgb(WHITE))
                        .opacity(move || if dot() { 1.0_f32 } else { 0.0 }),
                ),
        )
        .child(
            text(move || ends(store).1)
                .text_size(px(OSD_DETAIL))
                .text_color(secondary()),
        )
}

fn number_and_name(store: PanelsStore, channel: usize, game_channel: Option<&str>) -> String {
    let hooks = store.hooks();
    if let Some((_, ch_name)) = (hooks.recorded_info)() {
        return ch_name;
    }
    // As in the guide: its place in the list on screen.
    let name = (hooks.channel_name)(channel);
    let number = (hooks.channel_number)(channel);
    let privacy = (store.hooks().score_privacy)();
    if let Some(label) = game_channel {
        return crate::kit::listing_labels::playback_channel(number, &name, Some(label), privacy);
    }
    crate::kit::listing_labels::channel_label(&name, number, privacy)
}

fn panel_replay(store: PanelsStore) -> Option<crate::kit::listing_labels::ReplayLabels> {
    let hooks = store.hooks();
    if (hooks.pending_channel)().is_some_and(|pending| (hooks.playing_channel)() != Some(pending)) {
        return None;
    }
    (hooks.replay_labels)()
}

fn panel_game(store: PanelsStore) -> Option<PanelGame> {
    let hooks = store.hooks();
    if let Some(pending) = (hooks.pending_channel)()
        && (hooks.playing_channel)() != Some(pending)
    {
        return None;
    }
    (hooks.game)()
}

pub(super) fn info_card(
    store: PanelsStore,
    kit: Kit,
    panel: impl Fn() -> Rgba + Copy + 'static,
) -> impl IntoElement {
    let hooks = store.hooks();
    let channel = move || program(store).0;
    let now = move || program(store).1;
    let catalog_next = hooks.catalog.clone();
    let stream_format = hooks.stream_format.clone();
    let format = move || stream_format();
    let on_demand_logo = hooks.playing_kind.clone();
    let recorded_title = hooks.recorded_info.clone();
    let on_demand_next = hooks.playing_kind.clone();
    let game_title = move || panel_game(store);
    let game_line = computed(game_title);
    let replay = computed(move || panel_replay(store));
    let replay_kickoff = hooks.replay_kickoff.clone();
    let replay_kickoff = computed(move || replay_kickoff());
    let next = computed(move || {
        if on_demand_next().is_on_demand() {
            return None;
        }
        let p = catalog_next().program_at(channel(), now().end);
        let listing = catalog_next().listing(channel(), p);
        let privacy = (store.hooks().score_privacy)();
        let title = if game_line.with(Option::is_some)
            || replay.with(Option::is_some)
            || privacy.hides_playback()
        {
            match listing {
                Some(Listing::Title(title) | Listing::Live(title))
                    if p.start >= now().end
                        && !title.trim().is_empty()
                        && privacy.playback_title_visible(&title) =>
                {
                    title
                }
                _ => return None,
            }
        } else {
            crate::kit::listing_labels::listing(listing)
        };
        Some(crate::kit::i18n::trf(
            "Next  {time}  {title}",
            &[
                ("time", (&clock(p.start)).into()),
                ("title", (&title).into()),
            ],
        ))
    });
    let logo_url = computed(move || {
        if on_demand_logo().is_on_demand() {
            None
        } else {
            logo(store, channel())
        }
    });
    view()
        .test_id("player-card")
        .flex_row()
        .items_center()
        .gap(px(20.0))
        .px(px(22.0))
        .py(px(16.0))
        .rounded(px(RADIUS_LARGE))
        .bg(panel)
        .child(when(
            move || game_line.with(Option::is_none) || logo_url.with(Option::is_some),
            move || {
                view()
                    .w(px(LOGO_W))
                    .h(px(LOGO_H))
                    .flex_shrink_0()
                    .rounded(px(RADIUS))
                    .bg(tint(WHITE, RESTING_ALPHA))
                    .child(
                        image(crate::kit::content_image::source(move || {
                            logo_url.get().unwrap_or_else(no_logo)
                        }))
                        .w_full()
                        .h_full()
                        .object_fit(ResizeMode::Contain),
                    )
            },
        ))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(5.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            text(move || {
                                game_line.with(|game| {
                                    replay.with(|replay| {
                                        let label = game
                                            .as_ref()
                                            .map(|game| game.fixture.channel.as_str())
                                            .or_else(|| {
                                                replay
                                                    .as_ref()
                                                    .map(|replay| replay.channel.as_str())
                                            });
                                        number_and_name(store, channel(), label)
                                    })
                                })
                            })
                            .test_id("player-card-channel")
                            .flex_1()
                            .min_w(px(0.0))
                            .number_of_lines(move || {
                                if game_line.with(Option::is_some) {
                                    2_u32
                                } else {
                                    1
                                }
                            })
                            .text_size(px(OSD_DETAIL))
                            .text_color(secondary()),
                        )
                        .children((0..3).map(move |i| badge(store, format.clone(), i, game_line))),
                )
                .child(
                    text(move || {
                        if let Some(game) = game_title() {
                            return game.fixture.title;
                        }
                        recorded_title().map(|(title, _)| title).unwrap_or_else(|| {
                            let listing = current_listing(store);
                            replay.with(|replay| match replay {
                                Some(replay) => replay.listing(listing),
                                None => crate::kit::listing_labels::listing_with_privacy(
                                    listing,
                                    false,
                                    (store.hooks().score_privacy)(),
                                ),
                            })
                        })
                    })
                    .test_id("player-card-title")
                    .number_of_lines(move || {
                        if game_line.with(Option::is_some) || replay_kickoff.with(Option::is_some) {
                            2_u32
                        } else {
                            1
                        }
                    })
                    .text_size(px(OSD_TITLE))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(WHITE)),
                )
                .child(when(
                    move || game_line.with(Option::is_some),
                    move || {
                        text(move || {
                            game_line.with(|g| g.as_ref().map(game_status).unwrap_or_default())
                        })
                        .test_id("player-card-game")
                        .number_of_lines(1)
                        .text_size(px(OSD_DETAIL))
                        .text_color(rgb(WHITE))
                    },
                ))
                .child(dynamic(move || {
                    replay_kickoff.get().map(|kickoff| {
                        let start =
                            crate::kit::clock::label(kickoff, crate::kit::clock::wall_unix());
                        let start = (hooks.replay_labels)()
                            .and_then(|replay| replay.league)
                            .map(|league| {
                                crate::kit::sports_words::StartWording::for_league(&league)
                            })
                            .filter(|wording| {
                                *wording == crate::kit::sports_words::StartWording::MatchKickoff
                            })
                            .map_or_else(
                                || format!("{} · {start}", crate::kit::i18n::tr("Start time")),
                                |wording| wording.header_time(start.clone()),
                            );
                        text(start)
                            .test_id("player-card-kickoff")
                            .number_of_lines(1)
                            .text_size(px(OSD_DETAIL))
                            .text_color(secondary())
                    })
                }))
                .child(time_line(store, kit))
                .child(when(
                    move || next.with(Option::is_some),
                    move || {
                        text(move || next.get().unwrap_or_default())
                            .test_id("player-card-next")
                            .role(AccessibilityRole::Text)
                            .number_of_lines(1)
                            .text_size(px(OSD_DETAIL))
                            .text_color(secondary())
                    },
                ))
                .child(when(
                    move || rates_line(store).is_some(),
                    move || {
                        text(move || rates_line(store).unwrap_or_default())
                            .test_id("player-rates")
                            .number_of_lines(1)
                            .text_size(px(OSD_DETAIL))
                            .text_color(secondary())
                    },
                )),
        )
}

/// "59.94 fps · display 29.97 Hz": what plays beside the display's mode,
/// where the host reports its display (reactive). The display's rate stays
/// across zaps; the stream's comes with each stream's format.
fn rates_line(store: PanelsStore) -> Option<String> {
    let hooks = store.hooks();
    let hz = (hooks.display_hz)();
    let f = (hooks.stream_format)();
    let video = f.width > 0 && f.height > 0;
    rates(crate::kit::i18n::language(), f.fps, video, hz)
}

/// The channel-change banner: number and name, the program on now, its
/// progress and minutes left, in one compact panel. For a game (Sports):
/// its state, the matchup, the channel and how sure Patina is, and on a
/// remote one hint line (Right back to the game before, after a switch).
pub(super) fn banner(
    store: PanelsStore,
    kit: Kit,
    panel: impl Fn() -> Rgba + Copy + 'static,
) -> impl IntoElement {
    let hooks = store.hooks();
    let game = computed(move || panel_game(store));
    let keys_shown = hooks.keys_shown.clone();
    view()
        .child(when(
            move || game.with(Option::is_some),
            move || game_view(store, kit, panel, game, keys_shown.clone()),
        ))
        .child(when(
            move || game.with(Option::is_none),
            move || channel_banner(store, kit, panel),
        ))
}

fn channel_banner(store: PanelsStore, kit: Kit, panel: impl Fn() -> Rgba + Copy + 'static) -> View {
    let hooks = store.hooks();
    let keys_shown = hooks.keys_shown.clone();
    let verified_live_listing = hooks.verified_live_listing.clone();
    let live_games_hold = hooks.live_games_hold.clone();
    let replay = computed(move || panel_replay(store));
    let verification = computed(move || {
        replay.with(|replay| replay.as_ref().and_then(|replay| replay.verification_hint))
    });
    let channel = move || program(store).0;
    view()
        .test_id("player-banner")
        .gap(px(6.0))
        .px(px(20.0))
        .py(px(12.0))
        .rounded(px(RADIUS_LARGE))
        .bg(panel)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(14.0))
                .child(
                    text(move || {
                        replay.with(|replay| {
                            number_and_name(
                                store,
                                channel(),
                                replay.as_ref().map(|replay| replay.channel.as_str()),
                            )
                        })
                    })
                    .number_of_lines(1)
                    .text_size(px(OSD_TEXT))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(WHITE)),
                )
                .child(
                    text(move || {
                        let listing = current_listing(store);
                        use crate::kit::listing_labels::FixtureReplayStart;
                        use crate::kit::sports_words::StartWording;

                        replay.with(|replay| {
                            let Some(replay) = replay else {
                                return crate::kit::listing_labels::listing_with_privacy(
                                    listing,
                                    false,
                                    (store.hooks().score_privacy)(),
                                );
                            };
                            let wording = match replay.fixture_replay {
                                Some(FixtureReplayStart::Kickoff) => replay
                                    .league
                                    .as_ref()
                                    .map_or(StartWording::Generic, StartWording::for_league),
                                Some(FixtureReplayStart::Programme) => StartWording::Programme,
                                None => {
                                    return replay.listing(listing);
                                }
                            };
                            wording.watching_replay(&replay.title)
                        })
                    })
                    .flex_1()
                    .number_of_lines(1)
                    .text_size(px(OSD_TEXT))
                    .text_color(rgb(WHITE)),
                ),
        )
        .child(time_line(store, kit))
        .child(when(
            move || {
                shows_game_hint(&*keys_shown)
                    && (verification.get().is_some()
                        || live_games_hold() && verified_live_listing())
            },
            move || {
                game_hint_line(move || {
                    verification
                        .get()
                        .map_or_else(|| live_games_hint(true), verification_hint)
                        .to_owned()
                })
            },
        ))
}

/// The game's state now: Live, Final, or still to come. Scores never show.
fn state_word(game: &PanelGame) -> &'static str {
    match game.fixture.state {
        GameState::Live => crate::kit::i18n::tr("Live"),
        GameState::Final => crate::kit::sports_words::finished_label(game.league.as_ref()),
        GameState::Upcoming => crate::kit::i18n::tr("Upcoming"),
        GameState::Postponed => crate::kit::i18n::tr("Postponed"),
        GameState::Canceled => crate::kit::i18n::tr("Canceled"),
    }
}

/// The stage of play and the strength of the local evidence.
fn game_status(game: &PanelGame) -> String {
    let state = state_word(game);
    let sure = match game.fixture.sure {
        Sure::Verified => crate::kit::i18n::tr("On your channels"),
        Sure::Confirmed => crate::kit::sports_words::channel_confirmed(),
        Sure::Unsure => return state.to_owned(),
    };
    format!("{state} · {sure}")
}

fn banner_status(game: &PanelGame) -> String {
    if game.fixture.sure == Sure::Unsure {
        format!(
            "{} · {}",
            state_word(game),
            crate::kit::i18n::tr("Not verified")
        )
    } else {
        game_status(game)
    }
}

fn live_games_hint(live_games_hold: bool) -> &'static str {
    if live_games_hold {
        crate::kit::i18n::tr("Hold OK for Live games")
    } else {
        crate::kit::i18n::tr("OK: play bar, with Live games")
    }
}

fn verification_hint(noun: GameNoun) -> &'static str {
    crate::kit::i18n::tr(match noun {
        GameNoun::Game => "OK: Is this the game?",
        GameNoun::Match => "OK: Is this the match?",
    })
}

/// The remote's shortcut to Live games and, after a switch, the previous game.
fn hint(game: &PanelGame, live_games_hold: bool) -> String {
    if game.fixture.can_verify {
        let noun = crate::kit::sports_words::fixture_noun(game.league.as_ref());
        return verification_hint(noun).to_owned();
    }
    let ok = live_games_hint(live_games_hold);
    match &game.fixture.back_to {
        Some(back) => format!(
            "{ok} · {}",
            crate::kit::i18n::trf("Right: back to {game}", &[("game", back.into())])
        ),
        None => ok.to_owned(),
    }
}

fn shows_game_hint(keys_shown: &dyn Fn() -> bool) -> bool {
    crate::kit::scale::tv() || keys_shown()
}

fn game_hint_line(words: impl Fn() -> String + 'static) -> impl IntoElement {
    text(words)
        .test_id("player-banner-hint")
        .number_of_lines(1)
        // Hints read from across the room: 16 points at least.
        .text_size(px(OSD_TEXT))
        .text_color(secondary())
}

fn game_view(
    store: PanelsStore,
    kit: Kit,
    panel: impl Fn() -> Rgba + Copy + 'static,
    game: Memo<Option<PanelGame>>,
    keys_shown: std::rc::Rc<dyn Fn() -> bool>,
) -> View {
    let read = move |f: fn(&PanelGame) -> String| {
        move || game.with(|g| g.as_ref().map(f).unwrap_or_default())
    };
    view()
        .test_id("player-banner")
        .accessible(true)
        .label(read(|game| {
            format!(
                "{} · {} · {}",
                game.fixture.title,
                game.fixture.channel,
                banner_status(game)
            )
        }))
        .gap(px(4.0))
        .px(px(20.0))
        .py(px(12.0))
        .rounded(px(RADIUS_LARGE))
        .bg(panel)
        .child(
            text(read(|game| game.fixture.title.clone()))
                .test_id("player-banner-game")
                .number_of_lines(2)
                .text_size(px(OSD_TEXT))
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(WHITE)),
        )
        .child(
            text(read(|game| game.fixture.channel.clone()))
                .test_id("player-banner-channel")
                .number_of_lines(2)
                .text_size(px(OSD_DETAIL))
                .text_color(secondary()),
        )
        .child(
            text(read(banner_status))
                .test_id("player-banner-where")
                .number_of_lines(2)
                .text_size(px(OSD_DETAIL))
                .text_color(rgb(WHITE)),
        )
        .child(time_line(store, kit))
        .child(when(
            move || shows_game_hint(&*keys_shown),
            move || {
                let live_games_hold = store.hooks().live_games_hold;
                game_hint_line(move || {
                    game.with(|g| {
                        g.as_ref()
                            .map(|g| hint(g, live_games_hold()))
                            .unwrap_or_default()
                    })
                })
            },
        ))
}

/// Stream badge `index` (resolution class, frame rate, audio layout), once
/// the player reported it.
fn badge(
    store: PanelsStore,
    format: impl Fn() -> StreamFormat + Clone + 'static,
    index: usize,
    game: Memo<Option<PanelGame>>,
) -> impl IntoElement {
    let hooks = store.hooks();
    let playing_a = hooks.playing_channel.clone();
    let playing_b = hooks.playing_channel.clone();
    let value = move || {
        let mut format = format();
        // On Sports cards report fps only once, in the rates line when present.
        if game.with(Option::is_some) && rates_line(store).is_some() {
            format.fps = 0.0;
        }
        badges(&format).get(index).cloned()
    };
    let value_px = value.clone();
    let value_bg = value.clone();
    text(move || value().unwrap_or_default())
        .px(move || px(if value_px().is_some() { 6.0 } else { 0.0 }))
        .py(px(1.0))
        .rounded(px(4.0))
        .text_size(px(OSD_BADGE))
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(WHITE))
        .bg(move || {
            let alpha = if value_bg().is_some() {
                RESTING_ALPHA * 3
            } else {
                0
            };
            tint(WHITE, alpha)
        })
        .accessibility_elements_hidden(move || playing_a().is_none())
        .opacity(move || if playing_b().is_some() { 1.0_f32 } else { 0.0 })
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use iptv_epg::GuideStore;
    use iptv_guide::EpgSchedule;
    use iptv_guide::combined::{CombinedSchedule, SourceSchedule};

    use crate::kit::content_image::channel_logo as logo_in;

    const NOW: i64 = 1_800_000_000;

    /// A generated playlist: one channel with an http(s) logo, one with a
    /// logo the image loader must not be handed, one without.
    fn playlist(name: &str) -> EpgSchedule {
        let parsed = iptv_providers::m3u::parse_m3u(&format!(
            "#EXTM3U\n\
             #EXTINF:-1 tvg-logo=\" https://logo.example.test/{name}.png \",{name} One\n\
             http://stream.example.test/{name}/1\n\
             #EXTINF:-1 tvg-logo=\"file:///generated/{name}.png\",{name} Two\n\
             http://stream.example.test/{name}/2\n\
             #EXTINF:-1,{name} Three\n\
             http://stream.example.test/{name}/3\n"
        ));
        EpgSchedule::from_catalog(
            &parsed.groups,
            &parsed.channels.items,
            GuideStore::default(),
            NOW,
        )
    }

    #[test]
    fn a_single_playlist_card_shows_only_http_logos() {
        let schedule = playlist("alpha");
        assert_eq!(
            logo_in(&schedule, 0).as_deref(),
            Some("https://logo.example.test/alpha.png")
        );
        assert_eq!(logo_in(&schedule, 1), None);
        assert_eq!(logo_in(&schedule, 2), None);
        assert_eq!(logo_in(&schedule, 99), None);
    }

    #[test]
    fn a_combined_playlist_card_shows_the_owning_playlists_logo() {
        let part = |id, name: &str| SourceSchedule {
            id,
            name: name.into(),
            schedule: Rc::new(playlist(name)),
        };
        let all = CombinedSchedule::new(vec![part(1, "alpha"), part(2, "beta")], NOW);
        // Channels 0..3 are the first playlist's, 3..6 the second's.
        assert_eq!(
            logo_in(&all, 0).as_deref(),
            Some("https://logo.example.test/alpha.png")
        );
        assert_eq!(
            logo_in(&all, 3).as_deref(),
            Some("https://logo.example.test/beta.png")
        );
        assert_eq!(logo_in(&all, 4), None);
        assert_eq!(logo_in(&all, 5), None);
        assert_eq!(logo_in(&all, 99), None);
    }

    #[test]
    fn playback_status_and_verification_shortcut_use_the_fixture_league() {
        use iptv_core::sports::{EventKey, LeagueKey};
        use iptv_presentation::sports::watching::GameOnScreen;

        use super::{GameState, PanelGame, Sure, banner_status, hint, state_word};
        use crate::kit::i18n::in_language;

        let mut game = PanelGame {
            fixture: GameOnScreen {
                event: EventKey("generated-fixture".into()),
                state: GameState::Final,
                matchup: None,
                title: "Generated Bayview – Red Valley".into(),
                channel: "Local B".into(),
                sure: Sure::Unsure,
                back_to: None,
                can_verify: true,
            },
            league: None,
        };
        for (locale, league, status, shortcut) in [
            (
                "en",
                "premier-league",
                "Full time",
                "OK: Is this the match?",
            ),
            ("en", "nfl", "Final", "OK: Is this the game?"),
            (
                "fr",
                "premier-league",
                "Fin du match",
                "OK : Est-ce le match ?",
            ),
            ("fr", "nfl", "Terminé", "OK : Est-ce le match ?"),
        ] {
            game.league = Some(LeagueKey(league.into()));
            in_language(locale, || {
                assert_eq!(state_word(&game), status, "{locale}/{league}");
                assert_eq!(hint(&game, false), shortcut, "{locale}/{league}");
                assert_eq!(
                    format!(
                        "{} · {} · {}",
                        game.fixture.title,
                        game.fixture.channel,
                        banner_status(&game)
                    ),
                    format!(
                        "Generated Bayview – Red Valley · Local B · {status} · {}",
                        crate::kit::i18n::tr("Not verified")
                    )
                );
            });
        }
    }

    #[test]
    fn line_kind_tracks_live_catch_up_on_demand_and_no_channel() {
        use std::cell::RefCell;

        use nsh_core::element::{Runtime, create_root};
        use nsh_core::prelude::*;

        use super::{Line, line_kind};
        use crate::Playback;
        use crate::stores::fakes::panels::{FakePanelsPort, FakePanelsState, hooks};
        use crate::stores::panels::{PanelsHooks, PanelsStore};

        let rt = Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let playback_kind = signal(Playback::Live);
            let on_demand = signal(false);
            let playing_channel = signal(Some(1usize));

            let store = PanelsStore::new(
                FakePanelsPort {
                    state: Rc::new(FakePanelsState::default()),
                },
                PanelsHooks {
                    playback_kind: Rc::new(move || playback_kind.get()),
                    replay_controls: Rc::new(move || {
                        matches!(playback_kind.get(), Playback::CatchUp { .. }) || on_demand.get()
                    }),
                    playing_kind: Rc::new(move || {
                        crate::stores::player::PlayingKind::classify(
                            playing_channel.get(),
                            playback_kind.get(),
                            on_demand.get(),
                            false,
                        )
                    }),
                    playing_channel: Rc::new(move || playing_channel.get()),
                    ..hooks()
                },
            );

            let observed = Rc::new(RefCell::new(Vec::new()));
            let observed_in_computed = Rc::clone(&observed);
            let kind = computed(move || {
                let k = line_kind(store);
                observed_in_computed.borrow_mut().push(k);
                k
            });

            // Live with channel -> Progress.
            assert_eq!(kind.get(), Line::Progress);

            // No channel (still Live, not on-demand) -> Progress.
            playing_channel.set(None);
            assert_eq!(kind.get(), Line::Progress);

            // Catch-up -> Seek (tracked update).
            playing_channel.set(Some(1));
            playback_kind.set(Playback::CatchUp {
                start: 60,
                offset: 5,
                window: None,
            });
            assert_eq!(kind.get(), Line::Seek);

            // Back to Live -> Progress (tracked update).
            playback_kind.set(Playback::Live);
            assert_eq!(kind.get(), Line::Progress);

            // On-demand (recording or VOD) -> Seek (tracked update).
            on_demand.set(true);
            assert_eq!(kind.get(), Line::Seek);

            // Back to Live -> Progress (tracked update).
            on_demand.set(false);
            assert_eq!(kind.get(), Line::Progress);
            assert_eq!(
                *observed.borrow(),
                vec![
                    Line::Progress,
                    Line::Seek,
                    Line::Progress,
                    Line::Seek,
                    Line::Progress,
                ],
                "line_kind must reactively track playback_kind and on_demand_active"
            );
        });
        owner.dispose();
    }
}
