//! A row's channel: its place in the list (right-aligned), its logo in a
//! box, and its name, cut with two dots where it is too long. The playing
//! channel's number, name and ▶ marker take the accent.

use nsh_core::prelude::*;

use crate::kit::facts::{Kit, TouchHook};
use crate::kit::fonts::{CHANNEL, SANS};
use crate::kit::guide_appearance::{
    self as appearance, CELL_H, CELL_RADIUS, FAVORITE_TARGET, LOGO_PAD, LOGO_W,
};
use crate::kit::i18n::trf;
use crate::kit::scale::Scale;
use crate::kit::ui_kit::icons::{self, Icon};
use crate::stores::guide::{GuideCommand, GuideStore};
use crate::theme::BRIGHT_TEXT;

/// Before the number, between the parts, after the name.
const PAD: f32 = 8.0;
const GAP: f32 = 14.0;
const COMPACT_COLUMN: f32 = 220.0;
const NARROW_COLUMN: f32 = 320.0;
/// The ▶ marker after the playing channel's name.
const MARKER_W: f32 = 20.0;

/// Shown where a channel has no logo (an image needs a source).
pub(crate) use crate::kit::content_image::no_logo;

/// The room left for a name once the number, logo and controls are placed.
fn name_width(column: f32, number: f32, logo: f32, gap: f32, playing: bool, scale: f32) -> f32 {
    let marker = if playing { gap + MARKER_W * scale } else { 0.0 };
    column - number - logo - 2.0 * gap - scale * 2.0 * PAD - marker
}

pub(super) fn cell(
    store: GuideStore,
    (kit, touch): (Kit, TouchHook),
    at: Position,
    (channel, key): (Memo<Option<usize>>, Memo<Option<String>>),
    (column, size): (fn() -> f32, Scale),
    number_w: Memo<f32>,
    (editing, order_ready): (Memo<Option<bool>>, Memo<bool>),
) -> impl IntoElement {
    let playing =
        move || channel.get().is_some() && (store.hooks().playing_channel)() == channel.get();
    let color = move || {
        if editing.get() == Some(false) {
            rgb(crate::theme::FOCUSED_TEXT)
        } else if playing() {
            rgb(kit.with_theme(|t| t.guide().playing))
        } else {
            rgb(BRIGHT_TEXT)
        }
    };
    let show_logo = move || (store.hooks().show_channel_logos)();
    let is_favorite = computed(move || {
        (store.hooks().guide_data)();
        channel
            .get()
            .is_some_and(|ch| (store.hooks().favorites_contains)(ch))
    });
    let star_button = computed(move || {
        is_favorite.get()
            && appearance::favorite_press_offered()
            && !(store.hooks().guide_order_open)()
    });
    // Give text more room in narrow columns once the full-size star has
    // its own space. Use the same spacing on starred and unstarred rows.
    let spacing = move || {
        let width = column();
        if !appearance::favorite_press_offered() || width >= NARROW_COLUMN {
            (GAP, LOGO_W)
        } else if width >= COMPACT_COLUMN {
            (8.0, 48.0)
        } else {
            (4.0, 30.0)
        }
    };
    let gap = move || size.of(spacing().0);
    let logo_width = move || {
        if show_logo() {
            size.whole(spacing().1)
        } else {
            0.0
        }
    };
    let body_width = move || {
        column()
            - if star_button.get() {
                FAVORITE_TARGET
            } else {
                0.0
            }
    };
    let logo = move || {
        (store.hooks().guide_data)();
        channel
            .get()
            .and_then(|ch| (store.hooks().catalog)().channel_logo(ch))
            .unwrap_or_else(no_logo)
    };
    let is_selected = move || {
        if (store.hooks().guide_order_open)() {
            editing.get() == Some(true)
        } else {
            store.focus_channel() == at.index()
        }
    };
    // Only the resolved draft has rows that can be picked up and moved.
    let grips = move || order_ready.get() && crate::drag_editing();
    let open_menu = move || {
        if !(store.hooks().guide_order_open)()
            && let Some(ch) = channel.get()
        {
            (store.hooks().forgo_preview)();
            touch.notify();
            (store.hooks().open_menu_at)(ch);
        }
    };
    let channel_label = move |ch| {
        let hooks = store.hooks();
        (hooks.channel_label)((hooks.catalog)().channel_name(ch))
    };
    let body = view()
        .test_id("guide-channel")
        .accessible(true)
        .label(move || {
            (store.hooks().guide_data)();
            let Some(ch) = channel.get() else {
                return String::new();
            };
            let name = channel_label(ch);
            match (store.hooks().draft_playlist)(ch) {
                Some(playlist) => format!("{name}, {playlist}"),
                None => name,
            }
        })
        .role(move || {
            if (store.hooks().guide_order_open)() {
                AccessibilityRole::Row
            } else {
                AccessibilityRole::Button
            }
        })
        .accessibility_state(move || AccessibilityState {
            selected: is_selected(),
            ..Default::default()
        })
        .w(move || px(body_width()))
        .h_full()
        .px(move || size.px(PAD))
        .flex_row()
        .items_center()
        .gap(move || px(gap()))
        .on_long_press(open_menu)
        .on_context_menu(move |_: &nsh_core::ContextMenuEvent| open_menu())
        .on_press(move || {
            touch.notify();
            if crate::IOS {
                (store.hooks().settle_list)();
            }
            if (store.hooks().guide_order_open)() || super::closed_columns(store) {
                return;
            }
            (store.hooks().forgo_preview)();
            let view = (store.hooks().list_view)();
            let Some(row) = super::tapped_row(&view, key.get_untracked().as_deref()) else {
                return;
            };
            let now = store.focus_now_untracked();
            store.command(GuideCommand::Tap {
                row,
                minute: now,
                view,
            });
            (store.hooks().watch_focused)();
        })
        .child(
            // The place in the list on screen.
            text(move || {
                if (store.hooks().show_channel_numbers)() {
                    (at.index() + 1).to_string()
                } else {
                    String::new()
                }
            })
            .test_id("guide-channel-number")
            .w(move || px(number_w.get()))
            .number_of_lines(1)
            .text_right()
            .font_family(SANS)
            .text_size(move || size.text_px(CHANNEL))
            .text_color(color),
        )
        .child(
            appearance::logo_well(size, show_logo)
                .test_id("guide-channel-logo")
                .w(move || px(logo_width()))
                .bg(move || {
                    crate::guide::panels::grid_fill(store, kit.with_theme(|t| t.guide().cell))
                })
                .child(
                    image(crate::kit::content_image::source(logo))
                        .w(move || px((logo_width() - 2.0 * size.of(LOGO_PAD)).max(0.0)))
                        .h(move || px(size.whole(CELL_H) - 2.0 * size.of(LOGO_PAD)))
                        .object_fit(ResizeMode::Contain)
                        .opacity(move || if show_logo() { 1.0_f32 } else { 0.0_f32 }),
                ),
        )
        .child(
            text(move || {
                // Cells are made once per recycled slot: the index
                // alone does not change when the data does.
                (store.hooks().guide_data)();
                let Some(ch) = channel.get() else {
                    return String::new();
                };
                let star = is_favorite.get() && !star_button.get();
                let mut name = format!("{}{}", if star { "★ " } else { "" }, channel_label(ch));
                if let Some(playlist) = (store.hooks().draft_playlist)(ch) {
                    name = format!("{name} · {playlist}");
                }
                let scale = size.get();
                crate::kit::fonts::fit(
                    &name,
                    name_width(
                        body_width(),
                        number_w.get(),
                        logo_width(),
                        gap(),
                        playing(),
                        scale,
                    ) - if grips() {
                        size.whole(crate::kit::reorder_drag::GRIP_COLUMN)
                    } else {
                        0.0
                    },
                    CHANNEL * scale * (store.hooks().font_factor)(),
                )
            })
            .test_id("guide-channel-name")
            .flex_shrink(1.0)
            .number_of_lines(1)
            .font_family(SANS)
            .text_size(move || size.text_px(CHANNEL))
            .text_color(color),
        )
        .child(when(playing, move || {
            crate::kit::list_rows::triangle(size, || "▶")
                .test_id("guide-playing-marker")
                .text_color(move || rgb(kit.with_theme(|t| t.guide().playing)))
        }))
        .child(when(grips, move || {
            view()
                .test_id("guide-reorder-handle")
                .absolute()
                .right(px(0.0))
                .top(px(0.0))
                .bottom(px(0.0))
                .w(move || size.px(crate::kit::reorder_drag::GRIP_COLUMN))
                .items_center()
                .justify_center()
                .cursor(Cursor::Grab)
                .child(crate::kit::reorder_drag::grip(size))
        }));
    view()
        .w(move || px(column()))
        .flex_row()
        .items_center()
        .rounded(px(CELL_RADIUS))
        .bg(move || {
            if editing.get() == Some(false) {
                rgb(crate::theme::FOCUSED_CELL)
            } else {
                crate::tint(0, 0)
            }
        })
        .child(body)
        .child(when(
            move || star_button.get(),
            move || {
                view()
                    .test_id("guide-favorite-star")
                    .accessible(true)
                    .role(AccessibilityRole::Button)
                    .focusable(false)
                    .label(move || {
                        let name = channel.get().map_or_else(String::new, channel_label);
                        trf(
                            "Remove {channel} from favorites",
                            &[("channel", name.as_str().into())],
                        )
                    })
                    .size(px(FAVORITE_TARGET))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(px(CELL_RADIUS))
                    .cursor(Cursor::Pointer)
                    .hover(|s| s.bg(crate::tint(0xFFFFFF, crate::theme::RESTING_ALPHA)))
                    .on_long_press(open_menu)
                    .on_context_menu(move |_: &nsh_core::ContextMenuEvent| open_menu())
                    .on_press(move || {
                        if (store.hooks().guide_order_open)() {
                            return;
                        }
                        touch.notify();
                        if crate::IOS {
                            (store.hooks().settle_list)();
                        }
                        if super::closed_columns(store) {
                            return;
                        }
                        (store.hooks().forgo_preview)();
                        let view = (store.hooks().list_view)();
                        if let Some(key) = key
                            .get_untracked()
                            .filter(|k| super::tapped_row(&view, Some(k)).is_some())
                        {
                            (store.hooks().remove_favorite)(&key);
                        }
                    })
                    .child(
                        svg(icons::src(Icon::StarFilled))
                            .size(move || size.px(CHANNEL))
                            .text_color(color),
                    )
            },
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_have_the_room_the_column_leaves() {
        assert_eq!(
            name_width(461.0, 42.0, 60.0, 14.0, false, 1.0),
            461.0 - 16.0 - 42.0 - 60.0 - 2.0 * 14.0
        );
        assert_eq!(
            name_width(461.0, 42.0, 60.0, 14.0, true, 1.0),
            name_width(461.0, 42.0, 60.0, 14.0, false, 1.0) - MARKER_W - 14.0
        );
        // Scaled: the logo in whole px, the gaps with it.
        assert_eq!(
            name_width(461.0, 42.0, 53.0, 14.0 * 0.875, false, 0.875),
            461.0 - 42.0 - 53.0 - 0.875 * (16.0 + 2.0 * 14.0)
        );
    }
}
