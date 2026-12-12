//! Setup confirmation page before the runtime stages a chosen backup.
//!
//! Pure view over [`BackupStore`] — holds no `Ui`, no runtime/settings
//! references, no `WindowSet`, and no sibling feature imports.

use std::cell::Cell;

use nsh_core::prelude::*;

use crate::kit::facts::{Kit, TouchHook};
use crate::kit::fonts::MEDIUM;
use crate::kit::i18n::tr;
use crate::kit::scale::Scale;
use crate::kit::setup_view;
use crate::kit::ui_kit::icons::{self, Icon};
use crate::kit::ui_kit::{self, FocusScroll};
use crate::stores::backup::{BackupStore, RestoreChoice};
use crate::theme::{LIST_TEXT, RADIUS};

pub(crate) fn layer(
    store: BackupStore,
    kit: Kit,
    touch: TouchHook,
    covered: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let review = computed(move || store.review_id());
    dynamic(move || match review.get() {
        Some(id) => untracked(move || screen(store, id, kit, touch, covered)),
        None => view(),
    })
}

fn screen(
    store: BackupStore,
    id: u64,
    kit: Kit,
    touch: TouchHook,
    covered: impl Fn() -> bool + Copy + 'static,
) -> View {
    let size = Scale::new();
    let scrolling = FocusScroll::new();
    let last_scroll = Cell::new(0u64);
    effect(move || {
        if let Some(v) = store.view()
            && v.scroll_seq != last_scroll.get()
        {
            last_scroll.set(v.scroll_seq);
            scrolling.scroll_by(f32::from(v.scroll_dir) * size.of(96.0));
        }
    });
    let schedule_focused = move || {
        store
            .view()
            .is_some_and(|v| v.focus == RestoreChoice::Schedule)
    };
    let cancel = move || {
        store
            .view()
            .is_some_and(|v| v.focus == RestoreChoice::Cancel)
    };
    let reveal = move || kit.keys_shown() && store.view().is_some_and(|v| v.reveal);
    let intro = setup_view::intro(
        size,
        move || tr("Restore a backup"),
        move || tr("Review the selected backup before scheduling the restore."),
    );
    let content = view()
        .gap(move || size.px(14.0))
        .child(archive(store, kit, size))
        .child(
            ui_kit::body(size, move || {
                tr("When you reopen Patina, this backup replaces any current playlists, settings, favorites, groups, and watch history.")
            })
            .test_id("restore-warning")
            .text_color(rgb(LIST_TEXT)),
        )
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap(move || size.px(12.0))
                .child(scrolling.control(
                    setup_view::primary_kit(
                        kit,
                        touch,
                        size,
                        move || tr("Schedule restore"),
                        schedule_focused,
                        move || {
                            store.choose(id, RestoreChoice::Schedule);
                        },
                    ),
                    move || reveal() && schedule_focused(),
                ))
                .child(scrolling.control(
                    ui_kit::button_kit(kit, touch, size, move || tr("Cancel"), cancel, move || {
                        store.choose(id, RestoreChoice::Cancel);
                    }),
                    move || reveal() && cancel(),
                )),
        );
    setup_view::frame_kit(
        kit,
        size,
        move || tr("Library setup"),
        scrolling,
        setup_view::columns(size, intro, content),
    )
    .test_id("restore-review")
    .accessibility_elements_hidden(covered)
}

fn archive(store: BackupStore, kit: Kit, size: Scale) -> View {
    let filename = move || store.view().and_then(|v| v.filename);
    let shown = move || filename().unwrap_or_else(|| tr("Patina backup").to_owned());
    view()
        .test_id("restore-file")
        .rounded(px(RADIUS))
        .p(move || size.px(14.0))
        .flex_row()
        .items_center()
        .gap(move || size.px(14.0))
        .bg(move || rgb(kit.with_theme(|theme| theme.background.alt)))
        .child(
            svg(icons::src(Icon::Archive))
                .size(move || size.px(20.0))
                .flex_shrink_0()
                .text_color(move || rgb(kit.with_theme(|theme| theme.accent.light)))
                .accessibility_elements_hidden(true),
        )
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(move || size.px(4.0))
                .child(
                    ui_kit::body(size, shown)
                        .font_weight(MEDIUM)
                        .text_color(rgb(LIST_TEXT)),
                )
                .child(when(
                    move || filename().is_some(),
                    move || ui_kit::caption(size, move || tr("Patina backup")),
                )),
        )
}
