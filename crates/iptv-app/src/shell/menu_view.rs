//! Pure view for the guide's context menus as scrolling side panels, and
//! the program description popover (`MenuStore`).

use iptv_presentation::menu::MenuItem;
use nsh_core::Checked;
use nsh_core::prelude::*;

use crate::kit::facts::{Kit, TouchHook};
use crate::kit::fonts::{
    HEADER_BODY, HEADER_TIMES, LIST_ITEM, MEDIUM, SANS, SECTION, TITLE, text_size_to_fit,
    text_width,
};
use crate::kit::i18n::tr;
use crate::kit::list_rows::{self, Mark, ROW};
use crate::kit::scale::{Scale, tv_hint_size};
use crate::kit::ui_kit;
use crate::stores::menu::{MenuActivation, MenuPanelView, MenuStore};
use crate::theme::{LIST_TEXT, RADIUS_LARGE};
use crate::tint;
use iptv_presentation::sports::PanelTag;

/// Main context menu and program description layer (when not showing the
/// playlist visibility popup).
pub(crate) fn layer(
    store: MenuStore,
    kit: Kit,
    touch: TouchHook,
    menu_hidden: impl Fn() -> bool + Copy + 'static,
    layer_covered: impl Fn() -> bool + Copy + 'static,
    description_hidden: impl Fn() -> bool + Copy + 'static,
    description_bottom: impl Fn() -> f32 + Copy + 'static,
) -> impl IntoElement {
    when(
        move || !store.is_playlist_popup_open(),
        move || {
            menu_layer(
                store,
                kit,
                touch,
                menu_hidden,
                layer_covered,
                description_hidden,
                description_bottom,
            )
        },
    )
}

/// Playlist visibility popup layer (mounted above the guide sidebar).
pub(crate) fn playlist_layer(
    store: MenuStore,
    kit: Kit,
    touch: TouchHook,
    menu_hidden: impl Fn() -> bool + Copy + 'static,
    layer_covered: impl Fn() -> bool + Copy + 'static,
    description_hidden: impl Fn() -> bool + Copy + 'static,
    description_bottom: impl Fn() -> f32 + Copy + 'static,
) -> impl IntoElement {
    when(
        move || store.is_playlist_popup_open(),
        move || {
            menu_layer(
                store,
                kit,
                touch,
                menu_hidden,
                layer_covered,
                description_hidden,
                description_bottom,
            )
        },
    )
}

/// Width shared by the side panel and notices beside it.
pub(super) fn panel_width(size: Scale) -> f32 {
    size.whole(list_rows::CONTEXT_MENU_WIDTH)
        .min(crate::kit::viewport::size().width.0)
}

fn menu_layer(
    store: MenuStore,
    kit: Kit,
    touch: TouchHook,
    menu_hidden: impl Fn() -> bool + Copy + 'static,
    layer_covered: impl Fn() -> bool + Copy + 'static,
    description_hidden: impl Fn() -> bool + Copy + 'static,
    description_bottom: impl Fn() -> f32 + Copy + 'static,
) -> impl IntoElement {
    let panel = computed(move || store.panel_view());
    let open = move || panel.with(|p| p.open);
    let fixed_heading = move || panel.with(|p| p.fixed_heading.clone());
    let count = move || panel.with(|p| p.rows.len());
    let list = element_ref();
    let size = Scale::new();
    let focus = computed(move || panel.with(|p| p.focus));
    let channel_page = computed(move || panel.with(|p| p.channel_page));
    let last_channel_page = std::cell::Cell::new(0);
    let page_focus = signal(None::<MenuItem>);
    effect(move || {
        let page = channel_page.get();
        let page_changed = last_channel_page.replace(page) != page;
        let transfer = page_changed && open() && screen_reader();
        if !open() {
            page_focus.set(None);
        }
        if let Some(i) = focus.get()
            && (kit.keys_shown() || page_changed)
        {
            if transfer {
                page_focus.set(panel.with(|p| p.rows.get(i).and_then(|row| row.item)));
            }
            list.scroll_to_index(i as u32, percentage(0.5), px(0.0), false);
        }
    });
    let menu_opacity = move || if open() { 1.0_f32 } else { 0.0 };
    view()
        .absolute()
        .inset_0()
        .flex_row()
        // The description popover is in it and shows without the menu.
        .test_id("menu-layer")
        .accessibility_elements_hidden(move || {
            (!open() && !store.is_description_open()) || layer_covered()
        })
        .opacity(move || {
            if open() || store.is_description_open() {
                1.0_f32
            } else {
                0.0
            }
        })
        .pointer_events(move || {
            if open() {
                PointerEvents::Auto
            } else {
                PointerEvents::None
            }
        })
        .child(
            view()
                .flex_1()
                .bg(tint(0x000000, 0x80))
                .accessibility_elements_hidden(menu_hidden)
                .opacity(menu_opacity)
                .on_press(move || {
                    touch.notify();
                    store.close();
                }),
        )
        .child(
            view()
                .test_id("menu-panel")
                .w(move || px(panel_width(size)))
                .accessibility_elements_hidden(menu_hidden)
                .opacity(menu_opacity)
                .pt_safe_area()
                .px(px(12.0))
                .py(px(16.0))
                .bg(move || rgb(kit.with_theme(|t| t.background.panel)))
                .child(when(
                    move || fixed_heading().is_some(),
                    move || heading_band(store, kit, touch, size, panel),
                ))
                .child(
                    view()
                        .test_id("menu-scroll-viewport")
                        .flex_1()
                        .min_h(px(0.0))
                        .overflow_hidden()
                        .child(
                            nsh_core::element::list(count, move |at| {
                                // A recycled cell's position can change before the
                                // host delivers a press for the row it displayed.
                                let action = computed(move || {
                                    panel.with(|p| {
                                        p.rows.get(at.index()).map(|row| {
                                            (row.item, row.tag == Some(PanelTag::Confirmed))
                                        })
                                    })
                                });
                                let row_ref = element_ref();
                                effect(move || {
                                    if let Some(item) = action.get().and_then(|action| action.0)
                                        && page_focus.get() == Some(item)
                                    {
                                        drop(request_animation_frame(move |_| {
                                            if page_focus.get_untracked() == Some(item) {
                                                row_ref.set_accessibility_focus();
                                                page_focus.set(None);
                                            }
                                        }));
                                    }
                                });
                                dynamic(move || {
                                    menu_row(
                                        store,
                                        kit,
                                        touch,
                                        size,
                                        panel,
                                        at,
                                        action.get().unwrap_or_default(),
                                    )
                                    .element_ref(&row_ref)
                                })
                            })
                            .keys(move || {
                                panel.with(|p| p.rows.iter().map(|r| r.key).collect::<Vec<_>>())
                            })
                            .estimated_item_size(list_rows::pitch(size, ROW))
                            .element_ref(&list)
                            .absolute()
                            .inset_0(),
                        ),
                )
                .child(when(
                    move || kit.keys_shown() && panel.with(|p| p.hint.is_some()),
                    move || {
                        // Hints read from across the room: body size (16).
                        ui_kit::body(size, move || {
                            panel.with(|p| p.hint.clone().unwrap_or_default())
                        })
                        .test_id("menu-hint")
                        .text_size(move || tv_hint_size(size.text_px(HEADER_BODY)))
                        .accessible(false)
                        .flex_shrink(0.0)
                        .px(move || size.px(list_rows::INSET))
                        .pt(move || size.px(8.0))
                        .text_color(Mark::Plain.secondary())
                    },
                )),
        )
        .child(description(
            store,
            kit,
            touch,
            description_hidden,
            description_bottom,
        ))
}

/// The panel's heading band: a game's league above its matchup, with a
/// visible ‹ Back for pointer and touch on panels that ask for one.
fn heading_band(
    store: MenuStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    panel: Memo<MenuPanelView>,
) -> View {
    let heading = move || panel.with(|p| p.fixed_heading.clone().unwrap_or_default());
    let heading_width = signal(0.0_f32);
    let has_matchup = move || panel.with(|p| p.matchup.is_some());
    let fitted_heading = computed(move || {
        let width = heading_width.get();
        panel.with(|p| {
            p.matchup
                .as_ref()
                .filter(|_| width > 0.0)
                .map_or_else(heading, |matchup| {
                    let measure = text_width(size, TITLE, SANS, 400);
                    matchup.panel_title(|text| text.lines().all(|line| measure(line) <= width))
                })
        })
    });
    let kicker = move || panel.with(|p| p.kicker.clone());
    let state = move || panel.with(|p| p.state.clone());
    let score = move || panel.with(|p| p.score.clone());
    view()
        .flex_shrink(0.0)
        .flex_row()
        .items_center()
        .gap(move || size.px(10.0))
        .px(move || size.px(list_rows::INSET))
        .py(move || size.px(12.0))
        .bg(move || rgb(kit.with_theme(|theme| theme.background.alt)))
        .child(when(
            move || kit.back_controls() && panel.with(|p| p.back),
            move || {
                ui_kit::round_back(
                    36.0,
                    4.0,
                    || tint(0xffffff, crate::theme::RESTING_ALPHA),
                    || tr("Back"),
                    move || {
                        touch.notify();
                        store.back();
                    },
                )
                .size(move || {
                    px(if ui_kit::touch_surface() {
                        ui_kit::TOUCH
                    } else {
                        36.0
                    })
                })
                .test_id("menu-back")
            },
        ))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .child(when(
                    move || kicker().is_some(),
                    move || {
                        ui_kit::caption(size, move || kicker().unwrap_or_default())
                            .test_id("menu-kicker")
                            .text_color(Mark::Plain.secondary())
                            .number_of_lines(1)
                    },
                ))
                .child(
                    ui_kit::title(size, move || fitted_heading.get())
                        .test_id("menu-title")
                        .role(AccessibilityRole::Header)
                        .label(heading)
                        .on_layout(move |bounds: &Bounds<Points>| {
                            heading_width.set(bounds.size.width.0)
                        })
                        .number_of_lines(move || match store.sports_panel() {
                            Some((iptv_presentation::sports::Panel::Absence(_), _)) => 0_u32,
                            _ if kicker().is_some() => 2_u32,
                            _ => 1_u32,
                        })
                        .text_overflow(move || {
                            if has_matchup() {
                                nsh_core::EllipsizeMode::Clip
                            } else {
                                nsh_core::EllipsizeMode::default()
                            }
                        })
                        .text_size(move || {
                            if has_matchup() {
                                fitted_heading.with(|title| {
                                    text_size_to_fit(
                                        size,
                                        TITLE,
                                        SANS,
                                        400,
                                        title,
                                        heading_width.get(),
                                    )
                                })
                            } else {
                                size.text_px(TITLE)
                            }
                        }),
                )
                .child(when(
                    move || state().is_some(),
                    move || {
                        ui_kit::caption(size, move || state().unwrap_or_default())
                            .test_id("menu-game-state")
                            .text_color(Mark::Plain.secondary())
                            .number_of_lines(1)
                    },
                ))
                .child(when(
                    move || score().is_some(),
                    move || {
                        list_rows::name(size, move || score().unwrap_or_default())
                            .test_id("menu-game-score")
                            .font_weight(MEDIUM)
                            .text_color(rgb(LIST_TEXT))
                            .number_of_lines(0)
                    },
                )),
        )
}

fn menu_row(
    store: MenuStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    panel: Memo<MenuPanelView>,
    at: Position,
    (item, has_answer): (Option<MenuItem>, bool),
) -> View {
    let row = move || panel.with(|p| p.rows.get(at.index()).cloned());
    let focused = move || kit.keys_shown() && panel.with(|p| p.focus) == Some(at.index());
    let mark = move || Mark::of(focused(), false);
    let heading = move || row().is_some_and(|r| r.is_heading);
    let playlist_checked = move || row().and_then(|r| r.playlist_checked);
    let title = move || row().map(|r| r.title).unwrap_or_default();
    let subtitle = move || row().map(|r| r.subtitle).unwrap_or_default();
    let accessible_label = move || {
        let subtitle = subtitle();
        if subtitle.is_empty() {
            title()
        } else {
            format!("{} · {}", title(), subtitle)
        }
    };
    let wraps = move || row().is_some_and(|r| r.wraps);
    let well = move || row().and_then(|r| r.well);
    let tag = move || row().and_then(|r| r.tag);
    let accessible_label = move || {
        let label = accessible_label();
        match tag() {
            Some(tag) => format!("{label} · {}", tag_text(tag)),
            None => label,
        }
    };
    let name = list_rows::name(size, title)
        .number_of_lines(move || if wraps() { 0_u32 } else { 1 })
        .min_w(px(0.0))
        // Headings in the lists' heading size.
        .text_size(move || size.text_px(if heading() { SECTION } else { LIST_ITEM }))
        .text_color(move || match row() {
            Some(r) if r.is_heading => mark().secondary(),
            Some(r) if r.info && r.well.is_some() => mark().text(),
            Some(r) if r.info => mark().secondary(),
            Some(r) if r.enabled => mark().text(),
            _ => mark().disabled(),
        });
    let name = reserve_wrapped_text_height(name, wraps);
    let content = list_rows::row_minimum(
        size,
        move || {
            if subtitle().is_empty() {
                ROW
            } else {
                list_rows::ROW_TWO
            }
        },
        mark,
    )
    .justify_center()
    .py(move || size.px(if wraps() { 5.0 } else { 0.0 }))
    .role(move || match row() {
        Some(r) if r.is_heading => AccessibilityRole::Header,
        Some(r) if r.info => AccessibilityRole::Text,
        Some(r) if r.playlist_checked.is_some() => AccessibilityRole::Checkbox,
        _ => AccessibilityRole::Menuitem,
    })
    .label(accessible_label)
    .disabled(move || row().is_some_and(|r| !r.is_heading && !r.info && !r.enabled))
    .accessibility_state(move || AccessibilityState {
        selected: focused(),
        checked: playlist_checked().map(|on| if on { Checked::True } else { Checked::False }),
        ..Default::default()
    })
    .child(
        view()
            .flex_row()
            .items_center()
            .child(when(
                move || playlist_checked().is_some(),
                move || {
                    ui_kit::playlist_checkbox_kit(
                        kit,
                        size,
                        || true,
                        move || playlist_checked() == Some(true),
                        mark,
                    )
                    .mr(move || size.px(12.0))
                },
            ))
            .child(when(
                move || well().is_some(),
                move || {
                    view()
                        .test_id("menu-well")
                        .min_w(move || size.px(44.0))
                        .h(move || size.px(30.0))
                        .px(move || size.px(6.0))
                        .mr(move || size.px(12.0))
                        .items_center()
                        .justify_center()
                        .rounded(px(crate::theme::RADIUS))
                        .bg(move || rgb(kit.with_theme(|theme| theme.background.alt)))
                        .child(
                            ui_kit::caption(size, move || well().unwrap_or_default())
                                .font_weight(crate::kit::fonts::MEDIUM)
                                .text_color(rgb(LIST_TEXT))
                                .number_of_lines(1),
                        )
                },
            ))
            .child(name.flex_1())
            .child(when(
                move || tag().is_some(),
                move || {
                    ui_kit::caption(size, move || tag().map(tag_text).unwrap_or_default())
                        .test_id("menu-tag")
                        .ml(move || size.px(8.0))
                        .text_color(move || match tag() {
                            Some(PanelTag::Verified | PanelTag::Confirmed) => mark().text(),
                            _ => mark().secondary(),
                        })
                        .number_of_lines(1)
                },
            )),
    )
    .child(when(
        move || !subtitle().is_empty(),
        move || {
            let wraps = move || tag().is_none();
            reserve_wrapped_text_height(
                ui_kit::caption(size, subtitle)
                    .number_of_lines(move || if wraps() { 0_u32 } else { 1 })
                    .text_color(move || mark().secondary()),
                wraps,
            )
        },
    ));
    if let Some(item) = item {
        let content = content.on_press(move || {
            touch.notify();
            store.perform(item, MenuActivation::SELECT);
        });
        if has_answer {
            content
                .on_long_press(move || {
                    touch.notify();
                    store.perform(item, MenuActivation::CONTEXT);
                })
                .on_context_menu(move |_: &nsh_core::ContextMenuEvent| {
                    touch.notify();
                    store.perform(item, MenuActivation::CONTEXT);
                })
        } else {
            content
        }
    } else {
        content.focusable(false)
    }
}

fn reserve_wrapped_text_height(text: Text, wraps: impl Fn() -> bool + Copy + 'static) -> Text {
    let height = signal(0.0_f32);
    text.min_h(move || px(if wraps() { height.get() } else { 0.0 }))
        .on_text_layout(move |layout| {
            if wraps() {
                // Recycled menu rows must reserve the height at their final text width.
                let height_now = layout
                    .lines()
                    .iter()
                    .map(|line| line.height.0)
                    .sum::<f32>()
                    .ceil();
                if height.get_untracked() != height_now {
                    height.set(height_now);
                }
            }
        })
}

fn tag_text(tag: PanelTag) -> &'static str {
    match tag {
        PanelTag::Verified => tr("Verified"),
        PanelTag::NotVerified => tr("Not verified"),
        PanelTag::Confirmed => tr("Confirmed by you"),
    }
}

/// The description popover. Back or a tap closes it.
fn description(
    store: MenuStore,
    kit: Kit,
    touch: TouchHook,
    description_hidden: impl Fn() -> bool + Copy + 'static,
    description_bottom: impl Fn() -> f32 + Copy + 'static,
) -> impl IntoElement {
    let size = Scale::new();
    let desc = computed(move || store.description_view());
    let shown = move || desc.with(Option::is_some);
    let scrolling = store.description_scroll();
    effect(move || {
        if store.is_description_open() {
            scrolling.reset();
        }
    });
    view()
        .absolute()
        .inset_0()
        .items_end()
        .pt_safe_area()
        .px(px(40.0))
        .pt(px(40.0))
        .pb(move || px(description_bottom()))
        .bg(move || tint(0x000000, if shown() { 0x80 } else { 0 }))
        .test_id("description-layer")
        .accessibility_elements_hidden(description_hidden)
        .opacity(move || if shown() { 1.0_f32 } else { 0.0 })
        .pointer_events(move || {
            if shown() {
                PointerEvents::Auto
            } else {
                PointerEvents::None
            }
        })
        .on_press(move || {
            touch.notify();
            store.close();
        })
        .child(
            scrolling
                .view()
                .test_id("description-scroll")
                .max_h(percentage(1.0))
                .max_w(percentage(1.0))
                .w(px(480.0))
                .child(
                    view()
                        .gap(px(10.0))
                        .p(px(24.0))
                        .rounded(px(RADIUS_LARGE))
                        .bg(move || rgb(kit.with_theme(|t| t.background.panel)))
                        .child(
                            text(move || {
                                desc.with(|d| {
                                    d.as_ref().map(|d| d.title.clone()).unwrap_or_default()
                                })
                            })
                            .font_family(SANS)
                            .font_weight(MEDIUM)
                            .text_size(move || size.text_px(TITLE))
                            .text_color(rgb(LIST_TEXT)),
                        )
                        .child(
                            text(move || {
                                desc.with(|d| {
                                    d.as_ref().map(|d| d.subtitle.clone()).unwrap_or_default()
                                })
                            })
                            .font_family(SANS)
                            .text_size(move || size.text_px(HEADER_TIMES))
                            .text_color(Mark::Plain.secondary()),
                        )
                        .child(
                            text(move || {
                                desc.with(|d| {
                                    d.as_ref().map(|d| d.body.clone()).unwrap_or_default()
                                })
                            })
                            .font_family(SANS)
                            .text_size(move || size.text_px(HEADER_BODY))
                            .text_color(rgb(LIST_TEXT)),
                        )
                        .child(when(
                            move || desc.with(|d| d.as_ref().is_some_and(|d| d.can_record)),
                            move || {
                                ui_kit::button_kit(
                                    kit,
                                    touch,
                                    size,
                                    tr("Record"),
                                    || true,
                                    move || store.record_description(),
                                )
                            },
                        )),
                ),
        )
}
