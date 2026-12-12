//! Pure view for the recordings library screen.
//!
//! Renders [`RecordingsStore`] state and dispatches typed store commands; no
//! `Ui`, no `WindowSet`, and no direct runtime/settings access.

use iptv_core::recording::{Job, Status};
use iptv_presentation::recording::{PendingChange, status_label};
use nsh_core::prelude::*;

use crate::kit::facts::{Kit, TouchHook};
use crate::kit::i18n::tr;
use crate::kit::scale::Scale;
use crate::kit::ui_kit;
use crate::stores::recordings::{RecordingAction, RecordingsStore};

fn action_label(action: RecordingAction) -> &'static str {
    match action {
        RecordingAction::Cancel => tr("Cancel recording"),
        RecordingAction::Stop => tr("Stop recording"),
        RecordingAction::Play => tr("Play recording"),
        RecordingAction::Resume => tr("Resume recording"),
        RecordingAction::PlayFromBeginning => tr("Play from beginning"),
        RecordingAction::StopPlayback => tr("Stop playback"),
        RecordingAction::Delete => tr("Delete recording"),
    }
}

mod rows;
mod style;

fn format_date(store: RecordingsStore, unix: i64) -> String {
    iptv_presentation::clock::label(
        unix,
        store.wall_unix(),
        |t| store.local_offset_minutes(t),
        crate::kit::i18n::clock_style(),
    )
}

fn format_date_only(store: RecordingsStore, unix: i64) -> String {
    iptv_presentation::clock::date(
        unix,
        store.local_offset_minutes(unix),
        crate::kit::i18n::clock_style(),
    )
}

fn format_time_only(store: RecordingsStore, unix: i64) -> String {
    iptv_presentation::clock::time_at(
        unix,
        store.local_offset_minutes(unix),
        crate::kit::i18n::clock_style(),
    )
}

fn status(store: RecordingsStore, job: &Job) -> &'static str {
    let (change, opening) =
        store.read_screen(|s| (s.pending_change(job.id), s.pending_play == Some(job.id)));
    if let Some(change) = change {
        return match change {
            PendingChange::Stop => tr("Stopping…"),
            PendingChange::Cancel => tr("Canceling…"),
            PendingChange::Delete => tr("Deleting…"),
        };
    }
    if opening {
        return tr("Opening recording…");
    }
    if job.status == Status::Recording && job.bytes == 0 {
        tr("Starting recording")
    } else {
        tr(status_label(job.status))
    }
}

fn translated_reason(message: &str) -> &str {
    if message.is_empty() {
        ""
    } else if iptv_presentation::i18n::is_cataloged(message) {
        tr(message)
    } else {
        tr("Recording action failed")
    }
}

fn action_view(store: RecordingsStore, touch: TouchHook, size: Scale) -> impl IntoElement {
    view()
        .child(
            ui_kit::title(size, move || {
                store.read_screen(|s| {
                    s.focused()
                        .map(|j| j.request.title.clone())
                        .unwrap_or_default()
                })
            })
            .px(move || size.px(24.0))
            .py(move || size.px(16.0)),
        )
        .child(
            ui_kit::body(size, move || {
                store.read_screen(|s| {
                    s.focused()
                        .map(|j| {
                            let media =
                                format!("{:.2} {}", j.bytes as f64 / (1024.0 * 1024.0), tr("MiB"));
                            format!(
                                "{} · {}\n{}–{} · {}\n{}",
                                tr(status_label(j.status)),
                                j.request.channel_name,
                                format_date(store, j.request.start),
                                format_time_only(store, j.request.end),
                                media,
                                translated_reason(&j.message)
                            )
                        })
                        .unwrap_or_default()
                })
            })
            .px(move || size.px(24.0))
            .pb(move || size.px(16.0)),
        )
        .child(each(
            move || {
                store.read_screen(|s| {
                    s.focused()
                        .map(|j| {
                            store
                                .actions_for(j)
                                .into_iter()
                                .map(|action| (j.id, action))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default()
                })
            },
            |command| *command,
            move |command, index| {
                let (id, action) = command.get();
                style::action(
                    touch,
                    size,
                    move || action_label(action).to_owned(),
                    move || store.read_screen(|s| s.action == index.get()),
                    move || store.perform(id, action),
                )
            },
        ))
}

fn requirements(store: RecordingsStore) -> &'static str {
    if store.is_ipad() {
        tr("Keep Patina open and this device awake for recordings. \
             Recordings use local app storage and are excluded from backups.")
    } else {
        tr("Recordings continue when you close the player. \
             Recordings use local storage and are excluded from backups.")
    }
}

fn message(store: RecordingsStore) -> String {
    store.read_screen(|s| {
        s.error
            .as_ref()
            .map(|message| tr(message).to_owned())
            .unwrap_or_default()
    })
}

fn library_content(store: RecordingsStore, kit: Kit, touch: TouchHook, size: Scale) -> View {
    view()
        .absolute()
        .inset_0()
        .pt_safe_area()
        .pb_safe_area()
        .bg(rgb(style::WINDOW))
        .child(
            view()
                .flex_row()
                .items_center()
                .px(move || size.px(24.0))
                .min_h(move || size.px(72.0))
                .child(when(
                    move || kit.back_controls() && store.read_screen(|s| !s.actions),
                    move || {
                        style::action(touch, size, tr("Close"), || false, move || store.close())
                    },
                ))
                .child(view().flex_1())
                .child(ui_kit::title(size, tr("Recordings"))),
        )
        .child(rows::now_playing(store, touch, size))
        .child(when(
            move || store.read_screen(|s| !s.retired.is_empty()),
            move || retired_schedules(store, size),
        ))
        .child(
            ui_kit::body(size, move || message(store))
                .text_color(rgb(ui_kit::ERROR))
                .px(move || size.px(24.0)),
        )
        .child(when(
            move || store.read_screen(|s| s.visible().next().is_none()),
            move || {
                ui_kit::body(
                    size,
                    tr("No recordings here. Choose a program on now in the guide, then Record."),
                )
                .px(move || size.px(24.0))
                .py(move || size.px(24.0))
            },
        ))
        .child(recording_list(store, kit, touch, size))
        .child(
            ui_kit::caption(size, requirements(store))
                .px(move || size.px(24.0))
                .py(move || size.px(16.0)),
        )
}

/// What the upgrade that retired scheduled recording canceled. Read-only
/// text: nothing here takes focus or acts.
fn retired_schedules(store: RecordingsStore, size: Scale) -> View {
    view()
        .test_id("retired-schedules")
        .px(move || size.px(24.0))
        .py(move || size.px(12.0))
        .gap(move || size.px(6.0))
        .child(ui_kit::label(size, tr("Scheduled recording was removed")))
        .child(ui_kit::caption(
            size,
            tr("These schedules were canceled. Recordings already made are kept."),
        ))
        .child(ui_kit::caption(size, move || {
            store.read_screen(|s| {
                let mut lines = s
                    .retired
                    .iter()
                    .take(RETIRED_LINES)
                    .map(|r| retired_line(store, r))
                    .collect::<Vec<_>>();
                if s.retired.len() > RETIRED_LINES {
                    lines.push(format!("+{}", s.retired.len() - RETIRED_LINES));
                }
                lines.join("\n")
            })
        }))
}

const RETIRED_LINES: usize = 8;

fn retired_line(
    store: RecordingsStore,
    schedule: &iptv_core::recording::RetiredSchedule,
) -> String {
    use iptv_core::recording::Repeat;
    format!(
        "{} · {} · {} {} · {}",
        schedule.title,
        schedule.channel_name,
        format_date_only(store, schedule.start),
        format_time_only(store, schedule.start),
        match schedule.repeat {
            Repeat::Once => tr("Once"),
            Repeat::Daily => tr("Every day"),
            Repeat::Weekly => tr("Every week"),
            Repeat::Series => tr("Every matching program"),
        }
    )
}

fn library(store: RecordingsStore, kit: Kit, touch: TouchHook, size: Scale) -> View {
    view()
        .absolute()
        .inset_0()
        .child(
            library_content(store, kit, touch, size).accessibility_elements_hidden(move || {
                store.read_screen(|s| s.actions || s.delete_choice().is_some())
            }),
        )
        .child(when(
            move || store.read_screen(|s| s.actions),
            move || {
                view()
                    .absolute()
                    .inset_0()
                    .items_end()
                    .bg(crate::tint(0, 0x55))
                    .child(
                        view()
                            .w(move || size.px(400.0))
                            .max_w(percentage(0.9))
                            .h_full()
                            .pt_safe_area()
                            .pb_safe_area()
                            .bg(rgb(style::PANEL))
                            .child(style::header(store, kit, size, tr("Recordings")))
                            .child(scroll().flex_1().child(action_view(store, touch, size))),
                    )
            },
        ))
}

pub(crate) fn layer(
    store: RecordingsStore,
    kit: Kit,
    touch: TouchHook,
    covered: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let size = Scale::new();
    when(
        move || store.is_open(),
        move || {
            view()
                .absolute()
                .inset_0()
                .test_id("recordings-screen")
                .accessibility_elements_hidden(covered)
                .child(library(store, kit, touch, size))
                .child(rows::delete_confirmation(store, kit, touch, size))
        },
    )
}

fn recording_list(
    store: RecordingsStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
) -> impl IntoElement {
    let rows = element_ref();
    let focused =
        computed(move || store.read_screen(|s| s.visible().position(|j| Some(j.id) == s.focus)));
    effect(move || {
        if let Some(at) = focused.get() {
            rows.scroll_to_index(at as u32, percentage(0.5), px(0.0), false);
        }
    });
    list(
        move || store.read_screen(|s| s.visible().count()),
        move |at| rows::job_row(store, kit, touch, size, at),
    )
    .element_ref(&rows)
    .estimated_item_size(move || size.px(ui_kit::ROW_THREE + 24.0))
    .flex_1()
}
