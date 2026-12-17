//! The first-run / add-playlist wizard screen.
//!
//! Pure view over [`WizardStore`] — holds no `Ui`, no runtime/settings
//! references, no `WindowSet`, and no sibling feature imports.

mod entry;

use iptv_presentation::wizard::{Field, Notice, PlaylistKind, Target, WizardEvent};
use nsh_core::prelude::*;

use crate::kit::facts::{Kit, TouchHook};
use crate::kit::i18n::tr;
use crate::kit::list_rows::Mark;
use crate::kit::scale::Scale;
use crate::kit::setup_view;
use crate::kit::ui_kit::icons::{self, Icon};
use crate::kit::ui_kit::{self, ERROR};
use crate::kit::wizard_words as words;
use crate::stores::wizard::{WizardScreen, WizardStore};
use crate::theme::{LIST_TEXT, RADIUS, RESTING_ALPHA};
use crate::tint;

const WHITE: u32 = 0xFFFFFF;

pub(crate) fn layer(
    store: WizardStore,
    kit: Kit,
    touch: TouchHook,
    covered: impl Fn() -> bool + Copy + 'static,
    away_in_sports: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let screen = computed(move || store.screen());
    let editing = computed(move || store.is_editing());
    when(
        move || screen.get().is_some() && !away_in_sports(),
        move || {
            view()
                .absolute()
                .inset_0()
                .test_id("wizard-layer")
                .bg(move || rgb(kit.with_theme(|t| t.background.window)))
                .accessibility_elements_hidden(covered)
                .child(dynamic(move || {
                    let shown = screen.get();
                    // Built untracked: only a change of screen rebuilds it.
                    untracked(move || match shown {
                        Some(WizardScreen::Empty) => empty(store, kit, touch).into_element(),
                        Some(WizardScreen::ChooseType) => {
                            choose_type(store, kit, touch).into_element()
                        }
                        Some(WizardScreen::Form(kind)) => {
                            form(store, kit, touch, kind).into_element()
                        }
                        Some(WizardScreen::Processing) => {
                            processing(store, kit, touch).into_element()
                        }
                        Some(WizardScreen::Succeeded) => {
                            succeeded(store, kit, touch).into_element()
                        }
                        Some(WizardScreen::Failed) | None => {
                            failed(store, kit, touch).into_element()
                        }
                    })
                }))
                .child(when(
                    move || editing.get(),
                    move || entry::sheet(store, kit, touch),
                ))
        },
    )
}

fn focused(store: WizardStore, kit: Kit, target: Target) -> bool {
    kit.keys_shown() && store.focus() == Some(target)
}

/// A button for `target`, revealed when the keys focus it.
fn wizard_button(
    store: WizardStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    label: impl Fn() -> &'static str + Copy + 'static,
    scrolling: ui_kit::FocusScroll,
    target: Target,
) -> View {
    let has_focus = move || focused(store, kit, target);
    scrolling.control(
        ui_kit::button_kit(kit, touch, size, label, has_focus, move || {
            store.send(WizardEvent::Tap(target))
        }),
        has_focus,
    )
}

#[allow(clippy::too_many_arguments)]
fn choice(
    store: WizardStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    scrolling: ui_kit::FocusScroll,
    target: Target,
    title: impl Fn() -> &'static str + Copy + 'static,
    detail: impl Fn() -> &'static str + Copy + 'static,
    icon: Option<Icon>,
) -> View {
    let has_focus = move || focused(store, kit, target);
    let mark = move || Mark::of(has_focus(), false);
    let background = move || {
        if has_focus() {
            mark().bg()
        } else {
            rgb(kit.with_theme(|t| t.background.alt))
        }
    };
    scrolling.control(
        view()
            .role(AccessibilityRole::Button)
            .accessible(true)
            .label(move || title().to_owned())
            .hint(detail)
            .flex_row()
            .items_center()
            .gap(move || size.px(12.0))
            .p(move || size.px(14.0))
            .rounded(px(RADIUS))
            .bg(background)
            .on_press(move || {
                touch.notify();
                store.send(WizardEvent::Tap(target));
            })
            .children(icon.map(|icon| {
                svg(icons::src(icon))
                    .size(move || size.px(24.0))
                    .flex_shrink_0()
                    .text_color(move || mark().text())
            }))
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap(move || size.px(4.0))
                    .child(
                        ui_kit::body(size, title)
                            .font_weight(crate::kit::fonts::MEDIUM)
                            .text_color(move || mark().text()),
                    )
                    .child(ui_kit::caption(size, detail).text_color(move || mark().secondary())),
            )
            .child(
                ui_kit::label(size, "›")
                    .accessible(false)
                    .text_color(move || mark().text()),
            ),
        has_focus,
    )
}

fn empty(store: WizardStore, kit: Kit, touch: TouchHook) -> View {
    let size = Scale::new();
    let scrolling = ui_kit::FocusScroll::new();
    // Live: Android reports its document pickers after this is built.
    let can_restore = move || store.can_restore();
    let can_sync = move || store.can_sync();
    let content = view()
        .gap(move || size.px(10.0))
        .child(
            choice(
                store,
                kit,
                touch,
                size,
                scrolling,
                Target::AddPlaylist,
                || tr("Add a playlist"),
                || tr("Use a link, a file, or a provider login"),
                Some(Icon::ChannelList),
            )
            .test_id("wizard-welcome-add"),
        )
        .child(when(can_sync, move || {
            choice(
                store,
                kit,
                touch,
                size,
                scrolling,
                Target::SyncDevice,
                || tr("Import from another device"),
                || tr("Copy playlists, favorites and history over. No account needed."),
                Some(Icon::BackToApp),
            )
            .test_id("wizard-welcome-sync")
        }))
        .child(when(can_restore, move || {
            choice(
                store,
                kit,
                touch,
                size,
                scrolling,
                Target::RestoreBackup,
                || tr("Restore a backup"),
                || tr("Open a Patina or TiviMate backup"),
                Some(Icon::BackToApp),
            )
            .test_id("wizard-welcome-restore")
        }))
        .child(when(
            move || store.can_explore_sports(),
            move || {
                choice(
                    store,
                    kit,
                    touch,
                    size,
                    scrolling,
                    Target::ExploreSports,
                    || tr("Explore Sports"),
                    || tr("Browse fixtures before adding a playlist"),
                    None,
                )
                .test_id("wizard-welcome-sports")
            },
        ));
    setup_view::frame_kit(
        kit,
        size,
        || tr("Library setup"),
        scrolling,
        setup_view::columns(
            size,
            setup_view::intro(
                size,
                || tr("Set up your library"),
                move || {
                    if can_restore() || can_sync() {
                        tr("Add a playlist from your TV provider, or bring your library over from another Patina installation.")
                    } else {
                        tr("Add a playlist from your TV provider.")
                    }
                },
            ),
            content,
        )
        .test_id("wizard-welcome"),
    )
}

fn choose_type(store: WizardStore, kit: Kit, touch: TouchHook) -> View {
    let size = Scale::new();
    let scrolling = ui_kit::FocusScroll::new();
    let content = view()
        .gap(move || size.px(8.0))
        .children(store.kinds().into_iter().map(|kind| {
            choice(
                store,
                kit,
                touch,
                size,
                scrolling,
                Target::Kind(kind),
                move || words::kind_title(kind),
                move || words::kind_detail(kind),
                None,
            )
            .accessibility_state(move || AccessibilityState {
                selected: store.kind() == Some(kind),
                ..AccessibilityState::default()
            })
        }))
        .child(
            wizard_button(
                store,
                kit,
                touch,
                size,
                || tr("Back"),
                scrolling,
                Target::Back,
            )
            .self_start()
            .test_id("wizard-source-back"),
        );
    setup_view::frame_kit(
        kit,
        size,
        || tr("Library setup"),
        scrolling,
        setup_view::columns(
            size,
            setup_view::intro(
                size,
                || tr("Source type"),
                || tr("What did your provider give you?"),
            ),
            content,
        )
        .test_id("wizard-source-picker"),
    )
}

/// The field's value and error as the form shows them. A chosen file whose
/// copy is still being written shows its name at once, with "saving…".
fn field_state_shown(
    store: WizardStore,
    field: Field,
) -> (String, Option<iptv_presentation::wizard::FieldError>) {
    let (value, error) = store.field_state(field);
    match (field, store.saving_file()) {
        (Field::PlaylistFile, Some(name)) => (format!("{name}, {}", tr("saving…")), error),
        _ => (value, error),
    }
}

fn shown_value(field: Field, value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    match field {
        // The file field holds the app's copy; its name is what matters.
        Field::PlaylistFile => value.rsplit(['/', '\\']).next().unwrap_or(value).to_owned(),
        Field::EpgUrl => crate::kit::guide_source::masked_link(value),
        _ if field.is_secret() => "•".repeat(value.chars().count().clamp(4, 16)),
        _ => value.to_owned(),
    }
}

fn form_control(
    store: WizardStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    target: Target,
) -> View {
    let has_focus = move || focused(store, kit, target);
    view()
        .role(AccessibilityRole::Button)
        .accessible(true)
        .min_h(move || size.px(ui_kit::TOUCH))
        .px(move || size.px(12.0))
        .py(move || size.px(8.0))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(move || ui_kit::field_border_on(kit, has_focus()))
        .bg(move || ui_kit::field_fill_on(kit, has_focus()))
        .justify_center()
        .on_press(move || {
            touch.notify();
            store.send(WizardEvent::Tap(target));
        })
}

fn source_type(
    store: WizardStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    scrolling: ui_kit::FocusScroll,
    kind: PlaylistKind,
) -> View {
    let target = Target::SourceType;
    view()
        .gap(move || size.px(4.0))
        .child(ui_kit::caption(size, || tr("Source type")))
        .child(
            scrolling.control(
                form_control(store, kit, touch, size, target)
                    .test_id("wizard-source-type")
                    .label(move || format!("{} · {}", tr("Source type"), words::kind_title(kind)))
                    .accessibility_state(AccessibilityState {
                        expanded: Some(false),
                        has_popup: true,
                        ..AccessibilityState::default()
                    })
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(move || size.px(8.0))
                            .child(
                                ui_kit::body(size, move || words::kind_title(kind))
                                    .flex_1()
                                    .text_color(rgb(LIST_TEXT)),
                            )
                            .child(ui_kit::label(size, "⌄").accessible(false)),
                    ),
                move || focused(store, kit, target),
            ),
        )
}

fn field_row(
    store: WizardStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    scrolling: ui_kit::FocusScroll,
    field: Field,
) -> View {
    let target = Target::Field(field);
    let state = move || field_state_shown(store, field);
    let field_control = form_control(store, kit, touch, size, target)
        .test_id(match field {
            Field::PlaylistUrl => "wizard-field-PlaylistUrl",
            Field::PlaylistFile => "wizard-field-PlaylistFile",
            Field::EpgUrl => "wizard-field-EpgUrl",
            _ => "wizard-field",
        })
        .flex_1()
        .min_w(px(0.0))
        .label(move || {
            let (raw, error) = state();
            let label = words::label(field);
            let content = shown_value(field, &raw);
            let name = if content.is_empty() {
                label.to_owned()
            } else {
                format!("{label} · {content}")
            };
            if let Some(error) = error {
                format!("{name} · {}", words::field_error(error))
            } else {
                name
            }
        })
        .accessibility_state(move || AccessibilityState {
            invalid: state().1.is_some(),
            ..AccessibilityState::default()
        })
        .child(
            ui_kit::body(size, move || {
                let value = shown_value(field, &state().0);
                if value.is_empty() {
                    if field == Field::Password && store.kind() == Some(PlaylistKind::Emby) {
                        words::emby_password_hint().to_owned()
                    } else {
                        words::placeholder(field).to_owned()
                    }
                } else {
                    value
                }
            })
            .number_of_lines(move || if state().0.is_empty() { 0_u32 } else { 1 })
            .text_color(move || {
                if state().0.is_empty() {
                    ui_kit::secondary()
                } else {
                    rgb(LIST_TEXT)
                }
            }),
        );
    view()
        .gap(move || size.px(4.0))
        .child(ui_kit::caption(size, move || words::label(field)))
        .child(
            view()
                .flex_row()
                .gap(move || size.px(8.0))
                .child(scrolling.control(field_control, move || focused(store, kit, target)))
                .children((field == Field::PlaylistUrl).then(|| {
                    wizard_button(
                        store,
                        kit,
                        touch,
                        size,
                        || tr("Paste"),
                        scrolling,
                        Target::PastePlaylistLink,
                    )
                    .label(move || format!("{} · {}", tr("Paste"), words::label(field)))
                    .test_id("wizard-paste")
                    .flex_shrink_0()
                })),
        )
        .child(when(
            move || state().1.is_some(),
            move || {
                ui_kit::caption(size, move || state().1.map_or("", words::field_error))
                    .text_color(rgb(ERROR))
            },
        ))
}

fn form(store: WizardStore, kit: Kit, touch: TouchHook, kind: PlaylistKind) -> View {
    let state = move || store.form_state(kind);
    let banner = move || {
        let s = state();
        match (s.notice, s.failure) {
            (Some(Notice::ClipboardEmpty), _) => Some(tr("There is no text to paste.")),
            (Some(Notice::FileNotSaved), _) => {
                Some(tr("That file could not be saved. Choose it again."))
            }
            (None, Some(f)) => Some(words::failure(kind, f)),
            (None, None) => None,
        }
    };
    let expanded = move || state().optional_expanded;
    let size = Scale::new();
    let scrolling = ui_kit::FocusScroll::new();
    let options = Target::OptionalDetails;
    let submit = Target::Submit;
    let content = view()
        .gap(move || size.px(12.0))
        .child(source_type(store, kit, touch, size, scrolling, kind))
        .children(
            kind.fields()
                .iter()
                .copied()
                .filter(|field| field.is_required())
                .map(|field| field_row(store, kit, touch, size, scrolling, field)),
        )
        .child(
            scrolling.control(
                form_control(store, kit, touch, size, options)
                    .test_id("wizard-options")
                    .label(move || words::optional_details(kind).to_owned())
                    .accessibility_state(move || AccessibilityState {
                        expanded: Some(expanded()),
                        ..AccessibilityState::default()
                    })
                    .flex_row()
                    .items_center()
                    .justify_start()
                    .gap(move || size.px(8.0))
                    .child(
                        ui_kit::label(size, move || if expanded() { "⌄" } else { "›" })
                            .accessible(false),
                    )
                    .child(
                        ui_kit::body(size, move || words::optional_details(kind))
                            .text_color(rgb(LIST_TEXT)),
                    ),
                move || focused(store, kit, options),
            ),
        )
        .child(when(expanded, move || {
            view().gap(move || size.px(12.0)).children(
                kind.fields()
                    .iter()
                    .copied()
                    .filter(|field| !field.is_required())
                    .map(|field| field_row(store, kit, touch, size, scrolling, field)),
            )
        }))
        .child(when(
            move || banner().is_some(),
            move || ui_kit::caption(size, move || banner().unwrap_or("")).text_color(rgb(ERROR)),
        ))
        .child(when(
            move || state().has_http_url,
            move || {
                ui_kit::caption(
                    size,
                    tr("Not encrypted: HTTP can expose your login and viewing activity."),
                )
            },
        ))
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap(move || size.px(10.0))
                .child(
                    scrolling.control(
                        setup_view::primary_kit(
                            kit,
                            touch,
                            size,
                            || tr("Add playlist"),
                            move || focused(store, kit, submit),
                            move || store.send(WizardEvent::Tap(submit)),
                        )
                        .test_id("wizard-submit"),
                        move || focused(store, kit, submit),
                    ),
                )
                .child(wizard_button(
                    store,
                    kit,
                    touch,
                    size,
                    || tr("Back"),
                    scrolling,
                    Target::Back,
                )),
        );
    setup_view::frame_kit(
        kit,
        size,
        || tr("Library setup"),
        scrolling,
        setup_view::columns(
            size,
            setup_view::intro(
                size,
                || tr("Add a playlist"),
                move || match kind {
                    PlaylistKind::M3uUrl => {
                        tr("Use the M3U or M3U8 link your TV provider gave you.")
                    }
                    _ => words::kind_detail(kind),
                },
            ),
            content,
        )
        .accessibility_elements_hidden(move || store.is_editing())
        .test_id("wizard-form"),
    )
}

fn processing(store: WizardStore, kit: Kit, touch: TouchHook) -> View {
    let state = move || store.processing_state();
    let canceling = move || state().canceling;
    let progress = move || state().progress;
    let percent = move || progress().and_then(|p| p.percent());
    let kind = state().kind;
    let size = Scale::new();
    let scrolling = ui_kit::FocusScroll::new();
    let content = view()
        .gap(move || size.px(12.0))
        .child(
            ui_kit::body(size, move || {
                if canceling() {
                    tr("Canceling…").to_owned()
                } else {
                    words::stage(progress())
                }
            })
            .text_color(rgb(LIST_TEXT)),
        )
        .child(when(
            move || percent().is_some(),
            move || {
                view()
                    .h(px(4.0))
                    .rounded(px(2.0))
                    .bg(tint(WHITE, RESTING_ALPHA * 2))
                    .child(
                        view()
                            .h_full()
                            .rounded(px(2.0))
                            .w(move || percentage(f32::from(percent().unwrap_or(0)) / 100.0))
                            .bg(move || rgb(kit.with_theme(|t| t.accent.light))),
                    )
            },
        ))
        // OK does nothing here (no accidental cancel); Back or a tap cancels.
        .child(when(
            move || !canceling(),
            move || {
                wizard_button(
                    store,
                    kit,
                    touch,
                    size,
                    || tr("Cancel"),
                    scrolling,
                    Target::CancelImport,
                )
                .self_start()
            },
        ));
    setup_view::frame_kit(
        kit,
        size,
        || tr("Library setup"),
        scrolling,
        setup_view::columns(
            size,
            setup_view::intro(
                size,
                || tr("Adding the playlist"),
                move || words::kind_title(kind),
            ),
            content,
        ),
    )
}

fn succeeded(store: WizardStore, kit: Kit, touch: TouchHook) -> View {
    let emby = move || store.kind() == Some(PlaylistKind::Emby);
    let counts = move || {
        store
            .succeeded_counts()
            .map(|counts| {
                if emby() {
                    words::on_demand_counts(counts).join(" · ")
                } else {
                    words::counts(counts)
                }
            })
            .unwrap_or_default()
    };
    let size = Scale::new();
    let scrolling = ui_kit::FocusScroll::new();
    let done = Target::Done;
    setup_view::frame_kit(
        kit,
        size,
        || tr("Library setup"),
        scrolling,
        setup_view::columns(
            size,
            setup_view::intro(
                size,
                move || {
                    if emby() {
                        words::kind_title(PlaylistKind::Emby)
                    } else {
                        tr("Playlist added")
                    }
                },
                move || {
                    if emby() {
                        words::kind_detail(PlaylistKind::Emby)
                    } else {
                        tr("The guide now shows its channels.")
                    }
                },
            ),
            view()
                .gap(move || size.px(12.0))
                .child(ui_kit::body(size, counts).text_color(rgb(LIST_TEXT)))
                .child(
                    scrolling.control(
                        setup_view::primary_kit(
                            kit,
                            touch,
                            size,
                            move || {
                                if emby() {
                                    match store
                                        .succeeded_counts()
                                        .and_then(iptv_presentation::wizard::emby_destination)
                                    {
                                        Some(iptv_core::vod::Kind::Movie) => tr("Movies"),
                                        Some(iptv_core::vod::Kind::Series) => tr("Shows"),
                                        _ => tr("Done"),
                                    }
                                } else {
                                    tr("Watch")
                                }
                            },
                            move || focused(store, kit, done),
                            move || store.send(WizardEvent::Tap(done)),
                        )
                        .self_start(),
                        move || focused(store, kit, done),
                    ),
                ),
        ),
    )
}

fn failed(store: WizardStore, kit: Kit, touch: TouchHook) -> View {
    let message = move || {
        store
            .failed_state()
            .map_or("", |(kind, failure)| words::failure(kind, failure))
    };
    let size = Scale::new();
    let scrolling = ui_kit::FocusScroll::new();
    setup_view::frame_kit(
        kit,
        size,
        || tr("Library setup"),
        scrolling,
        setup_view::columns(
            size,
            setup_view::intro(size, || tr("This source cannot be used"), message),
            view().child(
                wizard_button(
                    store,
                    kit,
                    touch,
                    size,
                    || tr("Choose another type"),
                    scrolling,
                    Target::ChooseAnotherType,
                )
                .self_start(),
            ),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_and_file_paths_are_not_shown_in_full() {
        assert_eq!(shown_value(Field::Password, ""), "");
        assert_eq!(shown_value(Field::Username, ""), "");
        assert_eq!(shown_value(Field::Password, "ab"), "••••");
        assert_eq!(shown_value(Field::Mac, "00:1A:79:00:00:01"), "•".repeat(16));
        assert_eq!(
            shown_value(Field::PlaylistFile, "/data/files/playlists/1/list.m3u"),
            "list.m3u"
        );
        assert_eq!(
            shown_value(Field::Server, "http://panel.example.test"),
            "http://panel.example.test"
        );
    }
}
