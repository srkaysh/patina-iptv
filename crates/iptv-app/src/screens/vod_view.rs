//! On-demand (Movies, Shows, Continue watching, Recently added) view layer.
//!
//! Renders [`VodStore`] projections and dispatches typed commands. Owns no
//! reactive state, no `Ui`, and no runtime or settings calls.

use iptv_core::vod::{Card, Episode, Kind, Shelf};
use iptv_presentation::vod::Control;
use nsh_core::prelude::*;

use crate::kit::facts::{Kit, TouchHook};
use crate::kit::i18n::{tr, trf};
use crate::kit::scale::Scale;
use crate::kit::ui_kit;
use crate::stores::vod::{VodMessage, VodStatusFact, VodStore};

mod browser;
mod empty;

fn format_message(message: VodMessage) -> &'static str {
    match message {
        VodMessage::EmbySignIn => {
            tr("Emby sign-in expired. Edit the source and enter your password again.")
        }
        VodMessage::EmbyUnreachable => {
            tr("Cannot reach the Emby server. Check the connection and try again.")
        }
        VodMessage::LoadFailed => tr("On-demand library could not be loaded"),
        VodMessage::DetailsUnavailable => {
            tr("Details unavailable; refresh the playlist and try again")
        }
        VodMessage::PlaybackUnavailable => {
            tr("Playback unavailable; refresh the playlist and try again")
        }
        VodMessage::CapacityFull => tr(
            "No provider connection available while recording; stop a recording or check Streams at once",
        ),
        VodMessage::ReadyForNext => tr("Ready for the next episode"),
        VodMessage::TrailerUnavailable => tr("No app on this device can open the trailer link."),
    }
}

fn format_status(fact: VodStatusFact) -> String {
    match fact {
        VodStatusFact::Error(msg) => format_message(msg).to_owned(),
        VodStatusFact::Loading => tr("Loading…").to_owned(),
        VodStatusFact::Notice(msg) => format_message(msg).to_owned(),
        VodStatusFact::Idle => String::new(),
    }
}

pub(super) fn button(
    store: VodStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    control: Control,
    label: impl IntoReactive<SharedString>,
    callback: impl Fn() + 'static,
) -> View {
    ui_kit::button_kit(
        kit,
        touch,
        size,
        label,
        move || store.chrome().control == control,
        move || {
            store.set_control(control);
            callback();
        },
    )
    .accessibility_state(move || AccessibilityState {
        selected: store.chrome().control == control,
        ..Default::default()
    })
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Movie => tr("Film"),
        Kind::Series | Kind::Episode => tr("TV series"),
    }
}

pub(super) fn card_label(card: &Card, kind: bool) -> String {
    format!(
        "{}{}{} · {}{}",
        card.name,
        if kind {
            format!(" · {}", kind_name(card.key.kind))
        } else {
            String::new()
        },
        card.year.map(|y| format!(" · {y}")).unwrap_or_default(),
        card.source_name,
        if card.progress.completed {
            format!(" · {}", tr("Watched"))
        } else if card.progress.resume_ms() > 0 {
            trf(
                " · Resume at {minutes} min",
                &[("minutes", (card.progress.position_ms / 60_000).into())],
            )
        } else {
            String::new()
        }
    )
}

fn card_row(
    store: VodStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    at: Position,
) -> impl IntoElement {
    let card = move || store.card_at(at.index());
    let mixed = move || store.chrome().is_shelf;
    ui_kit::button_kit(
        kit,
        touch,
        size,
        move || {
            card()
                .as_ref()
                .map(|c| card_label(c, mixed()))
                .unwrap_or_default()
        },
        move || {
            card().is_some_and(|c| {
                store.chrome().control == Control::Catalog
                    && store.catalog().focused_key.as_ref() == Some(&c.key)
            })
        },
        move || {
            if let Some(card) = card() {
                store.select(card.key);
            }
        },
    )
    .test_id("vod-title")
    .accessibility_state(move || AccessibilityState {
        selected: card().is_some_and(|c| store.catalog().focused_key.as_ref() == Some(&c.key)),
        ..Default::default()
    })
}

pub(super) trait StartingAt {
    fn starting_at(self, at: Option<usize>) -> Self;
}

impl StartingAt for List {
    fn starting_at(self, at: Option<usize>) -> Self {
        match at {
            Some(at) => self.initial_scroll_index(at),
            None => self,
        }
    }
}

fn shelf_catalog(store: VodStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    let rows = element_ref();
    effect(move || {
        if let Some(at) = store.catalog().focused_index {
            rows.scroll_to_index(at as u32, percentage(0.5), px(0.0), false);
        }
    });
    let empty = when(
        move || store.chrome().show_empty,
        move || {
            ui_kit::body(size, move || {
                if store.chrome().shelf == Some(Shelf::ContinueWatching) {
                    tr("Nothing to continue yet. Titles you start on any playlist appear here.")
                } else {
                    tr(
                        "No titles found. Enable movie and series imports in playlist settings, then refresh your playlist.",
                    )
                }
            })
        },
    );
    let titles = list(
        move || store.catalog().cards_len,
        move |at| card_row(store, kit, touch, size, at),
    )
    .starting_at(store.focused_index_untracked())
    .element_ref(&rows)
    .flex_1();
    let more = when(
        move || store.catalog().has_more,
        move || {
            ui_kit::button_kit(
                kit,
                touch,
                size,
                tr("Load more"),
                || false,
                move || {
                    store.load_more_if_idle();
                },
            )
        },
    );
    let previous = when(
        move || store.catalog().has_previous && !store.chrome().has_details,
        move || {
            ui_kit::button_kit(
                kit,
                touch,
                size,
                tr("Load previous"),
                || false,
                move || {
                    store.load_previous_if_idle();
                },
            )
            .test_id("vod-previous")
        },
    );
    view()
        .flex_1()
        .gap(move || size.px(8.0))
        .child(empty)
        .child(previous)
        .child(titles)
        .child(more)
}

fn episode_label(ep: &Episode) -> String {
    let watched = if ep.progress.completed {
        format!(" · {}", tr("Watched"))
    } else {
        String::new()
    };
    format!("{} · {}{watched}", ep.number, ep.title)
}

fn episode_row(
    store: VodStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    at: Position,
) -> impl IntoElement {
    // A virtual cell can move. Rebuild its label and callback together so an
    // earlier tap always carries the identity shown when it was rendered.
    let row = computed(move || store.episode_at(at.index()));
    dynamic(move || {
        row.get().map(|rendered| {
            let key = rendered.episode.key.clone();
            let selected =
                computed(move || store.details().selected_episode.as_ref() == Some(&key));
            let label = episode_label(&rendered.episode);
            ui_kit::button_kit(
                kit,
                touch,
                size,
                label,
                move || selected.get(),
                move || store.select_and_play_episode(&rendered),
            )
            .w(move || size.px(300.0))
            .min_h(move || size.px(180.0))
            .mr(move || size.px(12.0))
            .justify_end()
            .test_id("vod-episode")
            .accessibility_state(move || AccessibilityState {
                selected: selected.get(),
                ..Default::default()
            })
        })
    })
}

fn episodes(store: VodStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    let rows = element_ref();
    let chosen = move || store.details().chosen_episode_index;
    effect(move || {
        if let Some(at) = chosen() {
            rows.scroll_to_index(at as u32, percentage(0.5), px(0.0), false);
        }
    });
    let season = button(
        store,
        kit,
        touch,
        size,
        Control::Seasons,
        move || format!("{} {}", tr("Season"), store.details().season),
        move || store.cycle_season(1),
    );
    let empty = when(
        move || store.details().episodes_empty,
        move || {
            ui_kit::body(
                size,
                tr("This playlist does not provide playable episodes for this series."),
            )
        },
    );
    let list = list(
        move || store.details().season_episodes_len,
        move |at| episode_row(store, kit, touch, size, at),
    )
    .starting_at(untracked(chosen))
    .element_ref(&rows)
    .horizontal()
    .estimated_item_size(move || size.px(312.0))
    .flex_1();
    view()
        .flex_1()
        .gap(move || size.px(8.0))
        .child(season)
        .child(empty)
        .child(list)
}

fn details(store: VodStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    let page = ui_kit::FocusScroll::new();
    let play_button = button(
        store,
        kit,
        touch,
        size,
        Control::Play,
        move || {
            if store.details().resumes {
                tr("Resume")
            } else {
                tr("Play")
            }
        },
        move || store.play(false),
    );
    let restart = button(
        store,
        kit,
        touch,
        size,
        Control::Restart,
        tr("Play from beginning"),
        move || store.play(true),
    );
    let next = when(
        move || store.details().has_next_episode,
        move || {
            button(
                store,
                kit,
                touch,
                size,
                Control::Next,
                tr("Next episode"),
                move || store.next_episode(),
            )
        },
    );
    let trailer = when(
        move || store.details().has_trailer,
        move || {
            button(
                store,
                kit,
                touch,
                size,
                Control::Trailer,
                tr("Trailer"),
                move || store.activate_control(Control::Trailer),
            )
        },
    );
    let actions = view()
        .flex_row()
        .flex_wrap()
        .gap(move || size.px(12.0))
        .child(when(
            move || store.chrome().can_retry,
            move || {
                button(
                    store,
                    kit,
                    touch,
                    size,
                    Control::Retry,
                    tr("Retry"),
                    move || store.retry(),
                )
                .test_id("vod-retry")
            },
        ))
        .child(play_button)
        .child(restart)
        .child(next)
        .child(trailer)
        .child(button(
            store,
            kit,
            touch,
            size,
            Control::Block,
            move || {
                if store.details().is_blocked {
                    tr("Unblock content")
                } else {
                    tr("Block content")
                }
            },
            move || store.toggle_block(),
        ));
    let seasons = when(
        move || store.details().is_series,
        move || {
            page.control(
                view()
                    .h(move || size.px(260.0))
                    .child(episodes(store, kit, touch, size)),
                move || matches!(store.chrome().control, Control::Seasons | Control::Episodes),
            )
        },
    );
    page.view().flex_1().child(
        view()
            .min_h(move || px(crate::kit::viewport::size().height.0 * 0.9))
            .gap(move || size.px(12.0))
            .child(
                browser::hero(store, touch, size)
                    .h(move || px(crate::kit::viewport::size().height.0 * 0.75)),
            )
            .child(page.control(actions, move || {
                matches!(
                    store.chrome().control,
                    Control::Retry
                        | Control::Play
                        | Control::Restart
                        | Control::Next
                        | Control::Trailer
                        | Control::Block
                )
            }))
            .child(seasons),
    )
}

fn detail_screen(
    store: VodStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    covered: impl Fn() -> bool + Copy + 'static,
) -> View {
    view()
        .absolute()
        .inset_0()
        .pt_safe_area()
        .pb_safe_area()
        .px(move || size.px(30.0))
        .pb(move || size.px(24.0))
        .bg(move || rgb(kit.with_theme(|t| t.background.window)))
        .test_id("vod-screen")
        .accessibility_elements_hidden(covered)
        .child(details(store, kit, touch, size))
        .child(when(
            move || kit.back_controls(),
            move || {
                view()
                    .absolute()
                    .top(move || size.px(24.0))
                    .right(move || size.px(30.0))
                    .child(ui_kit::button_kit(
                        kit,
                        touch,
                        size,
                        tr("Close"),
                        || false,
                        move || {
                            store.back();
                        },
                    ))
            },
        ))
        .child(ui_kit::body(size, move || {
            format_status(store.chrome().status)
        }))
}

fn library_screen(
    store: VodStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    covered: impl Fn() -> bool + Copy + 'static,
) -> View {
    let header = ui_kit::header_kit(
        kit,
        touch,
        size,
        move || match store.chrome().shelf {
            Some(Shelf::ContinueWatching) => tr("Continue watching"),
            Some(Shelf::RecentlyAdded) => tr("Recently added"),
            None if store.chrome().kind == Kind::Series => tr("Shows"),
            None => tr("Movies"),
        },
        move || store.close(),
    );
    let hint = ui_kit::caption(size, move || match store.chrome().shelf {
        Some(_) if store.chrome().has_details => tr(
            "Choose a title, then play or resume. Left/Right changes controls; Up/Down browses titles and episodes.",
        ),
        Some(Shelf::ContinueWatching) => tr(
            "Titles you have started on any playlist, most recent first. Choose one to resume it.",
        ),
        Some(Shelf::RecentlyAdded) => tr(
            "Newest titles from every playlist first, by the date each playlist added them; titles without a date follow by name.",
        ),
        None => tr(
            "Choose a title, then play or resume. Left/Right changes controls; Up/Down browses titles and episodes.",
        ),
    });
    let retry_button = when(
        move || store.chrome().can_retry,
        move || {
            button(
                store,
                kit,
                touch,
                size,
                Control::Retry,
                tr("Retry"),
                move || store.retry(),
            )
            .test_id("vod-retry")
        },
    );
    let error = ui_kit::body(size, move || {
        store
            .chrome()
            .error
            .map(|e| format_message(e).to_owned())
            .unwrap_or_default()
    });
    let notice = ui_kit::caption(size, move || {
        store
            .chrome()
            .notice
            .map(|e| format_message(e).to_owned())
            .unwrap_or_default()
    });
    let busy = ui_kit::caption(size, move || {
        if store.chrome().busy {
            tr("Loading…")
        } else {
            ""
        }
    });
    let content = when(
        move || store.chrome().has_details,
        move || details(store, kit, touch, size),
    )
    .otherwise(move || shelf_catalog(store, kit, touch, size));
    ui_kit::screen_kit(kit, size)
        .test_id("vod-screen")
        .accessibility_elements_hidden(covered)
        .child(header)
        .child(hint)
        .child(error)
        .child(retry_button)
        .child(notice)
        .child(busy)
        .child(content)
}

pub(crate) fn layer(
    store: VodStore,
    kit: Kit,
    touch: TouchHook,
    covered: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let size = Scale::new();
    when(
        move || store.is_open(),
        move || {
            when(
                move || store.chrome().in_browser,
                move || browser::screen(store, kit, touch, size, covered),
            )
            .otherwise(move || {
                when(
                    move || store.chrome().has_details,
                    move || detail_screen(store, kit, touch, size, covered),
                )
                .otherwise(move || library_screen(store, kit, touch, size, covered))
            })
        },
    )
}
