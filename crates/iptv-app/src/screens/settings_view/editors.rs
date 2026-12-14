//! Pure view for the settings screen's editors and dialogs (`SettingsStore`).

use std::rc::Rc;

use nsh_core::Checked;
use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

use super::WHITE;
use crate::kit::facts::{Kit, TouchHook};
use crate::kit::fonts::TITLE;
use crate::kit::i18n::tr;
use crate::kit::list_rows::{self, Mark, ROW};
use crate::kit::scale::Scale;
use crate::kit::ui_kit;
use crate::kit::ui_kit::entry::{self, KitSheet};
use crate::stores::settings_screen::{
    EditorAction, EditorKind, SettingsStore, VpnAction, VpnEditorView,
};
use crate::theme::{ERROR, LIST_TEXT, RADIUS, RESTING_ALPHA};
use crate::tint;

/// The side panels' widths and the dialogs' (dp at full size).
const CHOICE_W: f32 = 400.0;
const DIALOG_W: f32 = 480.0;

pub(super) fn layer(store: SettingsStore, kit: Kit, touch: TouchHook) -> impl IntoElement {
    let kind = computed(move || store.vpn_overlay().0);
    view()
        .test_id("settings-editor")
        .absolute()
        .inset_0()
        .child(dynamic(move || {
            let shown = kind.get();
            untracked(move || match shown {
                Some(EditorKind::Choice) => choice(store, kit, touch).into_element(),
                Some(EditorKind::Number) => stepper(store, kit, touch).into_element(),
                Some(EditorKind::Text) => text_sheet(store, kit, touch).into_element(),
                Some(EditorKind::Confirm) => confirm(store, kit, touch).into_element(),
                Some(EditorKind::VpnLink) => vpn_link(store, kit, touch).into_element(),
                Some(EditorKind::VpnPhoneSetup) => {
                    vpn_phone_setup(store, kit, touch).into_element()
                }
                Some(EditorKind::VpnServerPicker) => {
                    vpn_server_picker(store, kit, touch).into_element()
                }
                None => view().into_element(),
            })
        }))
}

fn backdrop(store: SettingsStore, touch: TouchHook) -> View {
    view()
        .absolute()
        .inset_0()
        .bg(tint(0x000000, 0x60))
        .on_press(move || {
            touch.notify();
            store.editor_action(EditorAction::Cancel);
        })
}

fn button(
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    label: &'static str,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    ui_kit::button_kit(kit, touch, size, move || tr(label), || false, on_press)
}

fn entry_mark(kit: Kit, focused: bool) -> Mark {
    Mark::of(focused && kit.keys_shown(), false)
}

fn side(kit: Kit, size: Scale, width: f32) -> View {
    view()
        .w(move || size.px(width))
        .pt_safe_area()
        .p(move || size.px(14.0))
        .gap(move || size.px(4.0))
        .bg(move || rgb(kit.with_theme(|t| t.background.alt)))
}

fn dialog(kit: Kit, size: Scale) -> View {
    ui_kit::card_kit(kit, size, DIALOG_W)
        .gap(move || size.px(14.0))
        .bg(move || rgb(kit.with_theme(|t| t.background.alt)))
}

fn choice(store: SettingsStore, kit: Kit, touch: TouchHook) -> impl IntoElement {
    let size = Scale::new();
    let list = element_ref();
    let state = computed(move || store.choice_editor());
    let focus = computed(move || state.with(|c| c.as_ref().map(|c| c.focus)));
    effect(move || {
        if let Some(i) = focus.get() {
            list.scroll_to_index(i as u32, percentage(0.5), px(0.0), false);
        }
    });
    let entry = move |at: Position| {
        let selected = move || state.with(|c| c.as_ref().is_some_and(|c| c.selected == at.index()));
        let swatch = move || {
            state.with(|c| {
                c.as_ref()
                    .and_then(|c| c.options.get(at.index()).and_then(|(_, s)| *s))
            })
        };
        let label = move || {
            state.with(|c| {
                let Some(c) = c.as_ref() else {
                    return String::new();
                };
                let Some((name, _)) = c.options.get(at.index()) else {
                    return String::new();
                };
                format!(
                    "{}{name}",
                    if c.selected == at.index() {
                        "✓  "
                    } else {
                        "    "
                    }
                )
            })
        };
        let mark = move || entry_mark(kit, focus.get() == Some(at.index()));
        list_rows::row(size, ROW, mark)
            .role(AccessibilityRole::Option)
            .accessibility_state(move || AccessibilityState {
                selected: selected(),
                checked: Some(if selected() {
                    Checked::True
                } else {
                    Checked::False
                }),
                ..Default::default()
            })
            .flex_row()
            .items_center()
            .justify_start()
            .gap(move || size.px(10.0))
            .on_press(move || {
                touch.notify();
                store.editor_action(EditorAction::Pick(at.index()));
            })
            .child(
                list_rows::name(size, label)
                    .flex_1()
                    .text_color(move || mark().text()),
            )
            .child(
                view()
                    .w(move || size.px(18.0))
                    .h(move || size.px(18.0))
                    .rounded(px(4.0))
                    .border(px(1.0))
                    .border_color(move || mark().text())
                    .bg(move || swatch().map_or(tint(WHITE, 0), rgb))
                    .opacity(move || if swatch().is_some() { 1.0_f32 } else { 0.0 }),
            )
    };
    view()
        .absolute()
        .inset_0()
        .flex_row()
        .justify_end()
        .child(backdrop(store, touch))
        .child(
            side(kit, size, CHOICE_W)
                .child(
                    ui_kit::title(size, move || {
                        state.with(|c| c.as_ref().map_or("", |c| c.subject))
                    })
                    .px(move || size.px(14.0))
                    .py(move || size.px(8.0)),
                )
                .child(
                    nsh_core::element::list(
                        move || state.with(|c| c.as_ref().map_or(0, |c| c.options.len())),
                        entry,
                    )
                    .estimated_item_size(list_rows::pitch(size, ROW))
                    .element_ref(&list)
                    .flex_1(),
                ),
        )
}

fn step_button(
    touch: TouchHook,
    size: Scale,
    label: &'static str,
    act: impl Fn() + 'static,
) -> View {
    view()
        .role(AccessibilityRole::Button)
        .label(label)
        .w(move || size.px(56.0))
        .h(move || size.px(ui_kit::TOUCH))
        .items_center()
        .justify_center()
        .rounded(px(RADIUS))
        .bg(tint(WHITE, RESTING_ALPHA * 2))
        .on_press(move || {
            touch.notify();
            act();
        })
        .child(
            text(label)
                .text_size(move || size.text_px(TITLE))
                .text_color(rgb(LIST_TEXT)),
        )
}

fn stepper(store: SettingsStore, kit: Kit, touch: TouchHook) -> impl IntoElement {
    let size = Scale::new();
    let state = computed(move || store.number_editor());
    view()
        .absolute()
        .inset_0()
        .items_center()
        .justify_center()
        .child(backdrop(store, touch))
        .child(
            dialog(kit, size)
                .child(
                    ui_kit::title(size, move || {
                        state.with(|n| n.as_ref().map_or("", |n| n.subject))
                    })
                    .px(move || size.px(14.0))
                    .py(move || size.px(8.0)),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(move || size.px(20.0))
                        .child(step_button(touch, size, "−", move || {
                            store.editor_action(EditorAction::Step(-1));
                        }))
                        .child(
                            ui_kit::title(size, move || {
                                state.with(|n| {
                                    format!("◀  {}  ▶", n.as_ref().map_or("", |n| n.shown.as_str()))
                                })
                            })
                            .text_color(move || rgb(kit.with_theme(|t| t.accent.light))),
                        )
                        .child(step_button(touch, size, "+", move || {
                            store.editor_action(EditorAction::Step(1));
                        })),
                )
                .child(
                    ui_kit::caption(size, move || {
                        state.with(|n| n.as_ref().map_or_else(String::new, |n| n.range.clone()))
                    })
                    .px(move || size.px(14.0)),
                )
                .child(
                    view()
                        .flex_row()
                        .gap(move || size.px(12.0))
                        .justify_end()
                        .child(button(kit, touch, size, "Cancel", move || {
                            store.editor_action(EditorAction::Cancel);
                        }))
                        .child(button(kit, touch, size, "Keep", move || {
                            store.editor_action(EditorAction::Commit);
                        })),
                ),
        )
}

fn text_sheet(store: SettingsStore, kit: Kit, touch: TouchHook) -> View {
    let initial_label = store
        .text_editor()
        .map_or_else(String::new, |t| t.subject.to_owned());
    let current = move || store.text_editor().map_or_else(String::new, |t| t.text);
    let note = move || {
        if store.text_editor().is_some_and(|t| t.invalid) {
            tr("That is not a valid value here").to_owned()
        } else {
            String::new()
        }
    };
    entry::panel_kit(
        kit,
        touch,
        KitSheet {
            label: initial_label,
            placeholder: "",
            keyboard: KeyboardType::Default,
            masked: false,
            current: Rc::new(current),
            note: Rc::new(note),
            set: Rc::new(move |t: &str| {
                store.editor_action(EditorAction::SetText(t.to_owned()));
            }),
            done: Rc::new(move || store.editor_action(EditorAction::Commit)),
            cancel: Rc::new(move || store.editor_action(EditorAction::Cancel)),
        },
    )
}

fn confirm(store: SettingsStore, kit: Kit, touch: TouchHook) -> impl IntoElement {
    let size = Scale::new();
    let state = computed(move || store.confirm_editor());
    view()
        .absolute()
        .inset_0()
        .items_center()
        .justify_center()
        .child(backdrop(store, touch))
        .child(
            dialog(kit, size)
                .child(ui_kit::title(size, move || {
                    state.with(|c| format!("{}?", c.as_ref().map_or("", |c| c.subject)))
                }))
                .child(ui_kit::body(size, move || {
                    state.with(|c| c.as_ref().map_or("", |c| c.question))
                }))
                .child(
                    view()
                        .flex_row()
                        .gap(move || size.px(12.0))
                        .justify_end()
                        .child(button(kit, touch, size, "Cancel", move || {
                            store.editor_action(EditorAction::Cancel);
                        }))
                        .child(ui_kit::button_kit(
                            kit,
                            touch,
                            size,
                            move || state.with(|c| c.as_ref().map_or("", |c| c.subject)),
                            || true,
                            move || store.editor_action(EditorAction::Commit),
                        )),
                ),
        )
}

fn vpn_link(store: SettingsStore, kit: Kit, touch: TouchHook) -> View {
    let initial = store.vpn_overlay().2;
    let (label, placeholder) = match initial {
        Some(VpnEditorView::Link {
            title, placeholder, ..
        }) => (title, placeholder),
        _ => (String::new(), ""),
    };
    let current = move || match store.vpn_overlay().2 {
        Some(VpnEditorView::Link { text, .. }) => text,
        _ => String::new(),
    };
    let note = move || match store.vpn_overlay().2 {
        Some(VpnEditorView::Link { note, .. }) => note,
        _ => String::new(),
    };
    entry::panel_kit(
        kit,
        touch,
        KitSheet {
            label,
            placeholder,
            keyboard: KeyboardType::Url,
            masked: false,
            current: Rc::new(current),
            note: Rc::new(note),
            set: Rc::new(move |t: &str| {
                store.editor_action(EditorAction::Vpn(VpnAction::SetLinkText(t.to_owned())));
            }),
            done: Rc::new(move || store.editor_action(EditorAction::Vpn(VpnAction::SubmitLink))),
            cancel: Rc::new(move || store.editor_action(EditorAction::Vpn(VpnAction::Cancel))),
        },
    )
}

fn vpn_phone_setup(store: SettingsStore, kit: Kit, touch: TouchHook) -> impl IntoElement {
    let size = Scale::new();
    let state = computed(move || store.vpn_overlay().2);
    let qr_markup = computed(move || {
        state.with(|v| match v {
            Some(VpnEditorView::PhoneSetup { qr_svg, .. }) => qr_svg.clone(),
            _ => String::new(),
        })
    });
    let expired =
        move || state.with(|v| matches!(v, Some(VpnEditorView::PhoneSetup { expired: true, .. })));
    let focus = move || {
        state.with(|v| match v {
            Some(VpnEditorView::PhoneSetup { focus, .. }) => *focus,
            _ => 0,
        })
    };
    view()
        .test_id("vpn-phone-setup")
        .absolute()
        .inset_0()
        .items_center()
        .justify_center()
        .child(
            view()
                .absolute()
                .inset_0()
                .bg(tint(0x000000, 0x70))
                .on_press(move || {
                    touch.notify();
                    store.editor_action(EditorAction::Vpn(VpnAction::Cancel));
                }),
        )
        .child(
            ui_kit::card_kit(kit, size, 720.0)
                .gap(move || size.px(14.0))
                .bg(move || rgb(kit.with_theme(|t| t.background.alt)))
                .child(ui_kit::title(size, move || tr("Set up from phone")))
                .child(
                    view()
                        .flex_row()
                        .gap(move || size.px(20.0))
                        .items_center()
                        .child(
                            view()
                                .w(move || size.px(200.0))
                                .h(move || size.px(200.0))
                                .rounded(px(RADIUS))
                                .bg(rgb(WHITE))
                                .p(move || size.px(6.0))
                                .role(AccessibilityRole::Image)
                                .accessible(true)
                                .label(|| tr("VPN setup QR code"))
                                .child(dynamic(move || {
                                    let markup = qr_markup.get();
                                    if markup.is_empty() {
                                        view().into_element()
                                    } else {
                                        svg(ImageSrc::svg_markup(&markup))
                                            .w(percentage(1.0))
                                            .h(percentage(1.0))
                                            .into_element()
                                    }
                                })),
                        )
                        .child(
                            view()
                                .flex_1()
                                .min_w(px(0.0))
                                .gap(move || size.px(8.0))
                                .child(ui_kit::body(size, move || {
                                    if expired() {
                                        tr("This setup code expired. Choose Show new code to try again.")
                                    } else {
                                        tr("Point your phone or tablet camera at this QR code (same trusted home Wi-Fi). Expires in 5 minutes.")
                                    }
                                }))
                                .child(ui_kit::caption(size, move || {
                                    state.with(|v| match v {
                                        Some(VpnEditorView::PhoneSetup { short_url, .. }) => {
                                            short_url.clone()
                                        }
                                        _ => String::new(),
                                    })
                                }))
                                .child(when(
                                    move || {
                                        state.with(|v| {
                                            matches!(
                                                v,
                                                Some(VpnEditorView::PhoneSetup {
                                                    error: Some(_),
                                                    ..
                                                })
                                            )
                                        })
                                    },
                                    move || {
                                        ui_kit::body(size, move || {
                                            state.with(|v| match v {
                                                Some(VpnEditorView::PhoneSetup {
                                                    error: Some(e),
                                                    ..
                                                }) => e.clone(),
                                                _ => String::new(),
                                            })
                                        })
                                        .text_color(rgb(ERROR))
                                    },
                                )),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .gap(move || size.px(10.0))
                        .justify_end()
                        .child(ui_kit::button_kit(
                            kit,
                            touch,
                            size,
                            move || {
                                if expired() {
                                    tr("Show new code")
                                } else {
                                    tr("Extend 5 min")
                                }
                            },
                            move || focus() == 0 && kit.keys_shown(),
                            move || {
                                if expired() {
                                    store.editor_action(EditorAction::Vpn(
                                        VpnAction::RestartPhoneSetup,
                                    ));
                                } else {
                                    store.editor_action(EditorAction::Vpn(
                                        VpnAction::ExtendPhoneSetup,
                                    ));
                                }
                            },
                        ))
                        .child(ui_kit::button_kit(
                            kit,
                            touch,
                            size,
                            move || tr("Enter link on TV"),
                            move || focus() == 1 && kit.keys_shown(),
                            move || {
                                store.editor_action(EditorAction::Vpn(VpnAction::FallbackEnterLink))
                            },
                        ))
                        .child(ui_kit::button_kit(
                            kit,
                            touch,
                            size,
                            move || tr("Cancel"),
                            move || focus() == 2 && kit.keys_shown(),
                            move || store.editor_action(EditorAction::Vpn(VpnAction::Cancel)),
                        )),
                ),
        )
}

fn vpn_server_picker(store: SettingsStore, kit: Kit, touch: TouchHook) -> impl IntoElement {
    let size = Scale::new();
    let list = element_ref();
    let state = computed(move || store.vpn_overlay().2);
    let focus = computed(move || {
        state.with(|v| match v {
            Some(VpnEditorView::ServerPicker {
                focus,
                footer_focus: None,
                ..
            }) => Some(*focus),
            _ => None,
        })
    });
    let footer_focus = move || {
        state.with(|v| match v {
            Some(VpnEditorView::ServerPicker { footer_focus, .. }) => *footer_focus,
            _ => None,
        })
    };
    let is_import = move || {
        state.with(|v| {
            matches!(
                v,
                Some(VpnEditorView::ServerPicker {
                    is_import: true,
                    ..
                })
            )
        })
    };
    effect(move || {
        if let Some(i) = focus.get() {
            list.scroll_to_index(i as u32, percentage(0.5), px(0.0), false);
        }
    });
    let entry = move |at: Position| {
        let selected = move || {
            state.with(|v| {
                matches!(
                    v,
                    Some(VpnEditorView::ServerPicker { selected, .. }) if *selected == at.index()
                )
            })
        };
        let label = move || {
            state.with(|v| {
                let Some(VpnEditorView::ServerPicker {
                    options, selected, ..
                }) = v
                else {
                    return String::new();
                };
                let Some((name, proto)) = options.get(at.index()) else {
                    return String::new();
                };
                let prefix = if *selected == at.index() {
                    "✓  "
                } else {
                    "    "
                };
                if proto.is_empty() {
                    format!("{prefix}{name}")
                } else {
                    format!("{prefix}{name}  ·  {proto}")
                }
            })
        };
        let spoken = move || {
            state.with(|v| {
                let Some(VpnEditorView::ServerPicker { options, .. }) = v else {
                    return String::new();
                };
                let Some((name, proto)) = options.get(at.index()) else {
                    return String::new();
                };
                if proto.is_empty() {
                    name.clone()
                } else {
                    format!("{name}, {proto}")
                }
            })
        };
        let mark = move || entry_mark(kit, focus.get() == Some(at.index()));
        list_rows::row(size, ROW, mark)
            .role(AccessibilityRole::Option)
            .accessible(true)
            .label(spoken)
            .accessibility_state(move || AccessibilityState {
                selected: selected(),
                checked: Some(if selected() {
                    Checked::True
                } else {
                    Checked::False
                }),
                ..Default::default()
            })
            .on_press(move || {
                touch.notify();
                store.editor_action(EditorAction::Vpn(VpnAction::PickServer(at.index())));
            })
            .child(
                list_rows::name(size, label).text_color(move || match mark() {
                    Mark::Focused => Mark::Focused.text(),
                    _ if selected() => rgb(kit.with_theme(|t| t.accent.light)),
                    _ => rgb(LIST_TEXT),
                }),
            )
    };
    view()
        .test_id("vpn-server-picker")
        .absolute()
        .inset_0()
        .flex_row()
        .child(view().flex_1().bg(tint(0x000000, 0x60)).on_press(move || {
            touch.notify();
            store.editor_action(EditorAction::Vpn(VpnAction::Cancel));
        }))
        .child(
            side(kit, size, 520.0)
                .child(
                    ui_kit::title(size, move || {
                        state.with(|v| match v {
                            Some(VpnEditorView::ServerPicker { title, .. }) => title.clone(),
                            _ => String::new(),
                        })
                    })
                    .px(move || size.px(14.0))
                    .py(move || size.px(6.0)),
                )
                .child(
                    ui_kit::caption(size, move || {
                        state.with(|v| match v {
                            Some(VpnEditorView::ServerPicker { subtitle, .. }) => subtitle.clone(),
                            _ => String::new(),
                        })
                    })
                    .px(move || size.px(14.0)),
                )
                .child(
                    nsh_core::element::list(
                        move || {
                            state.with(|v| match v {
                                Some(VpnEditorView::ServerPicker { options, .. }) => options.len(),
                                _ => 0,
                            })
                        },
                        entry,
                    )
                    .estimated_item_size(list_rows::pitch(size, ROW))
                    .element_ref(&list)
                    .flex_1(),
                )
                .child(when(is_import, move || {
                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap(move || size.px(10.0))
                        .justify_end()
                        .pt(move || size.px(8.0))
                        .child(ui_kit::button_kit(
                            kit,
                            touch,
                            size,
                            move || tr("Cancel"),
                            move || footer_focus() == Some(0) && kit.keys_shown(),
                            move || store.editor_action(EditorAction::Vpn(VpnAction::Cancel)),
                        ))
                        .child(ui_kit::button_kit(
                            kit,
                            touch,
                            size,
                            move || tr("Save"),
                            move || footer_focus() == Some(1) && kit.keys_shown(),
                            move || {
                                store.editor_action(EditorAction::Vpn(VpnAction::SaveImport {
                                    turn_on: false,
                                }))
                            },
                        ))
                        .child(ui_kit::button_kit(
                            kit,
                            touch,
                            size,
                            move || tr("Save and turn on"),
                            move || footer_focus() == Some(2) && kit.keys_shown(),
                            move || {
                                store.editor_action(EditorAction::Vpn(VpnAction::SaveImport {
                                    turn_on: true,
                                }))
                            },
                        ))
                })),
        )
}
