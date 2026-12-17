//! The playlists screen and its contextual sheets.
//!
//! Pure view over [`PlaylistsStore`] — holds no `Ui`, no runtime/settings
//! references, no `WindowSet`, and no sibling feature imports.

mod details_card;

use std::rc::Rc;

use iptv_library::SourceId;
use iptv_presentation::library::details;
use iptv_presentation::library::playlists::{Act, EditKind, Item, Layer, Only};
use iptv_presentation::wizard::Shown;
use nsh_core::prelude::*;

use crate::kit::facts::{Kit, TouchHook};
use crate::kit::i18n::{tr, trf};
use crate::kit::list_rows::{self, Mark};
use crate::kit::playlists_words::{self as words, PlaylistActivity};
use crate::kit::scale::Scale;
use crate::kit::ui_kit::entry::{KitSheet, panel_kit};
use crate::kit::ui_kit::{self, ERROR, ROW_THREE};
use crate::stores::playlists::PlaylistsStore;
use crate::tint;

const WHITE: u32 = 0xFFFFFF;
const CARD_W: f32 = 640.0;

fn mark(kit: Kit, focused: bool) -> Mark {
    Mark::of(focused && kit.keys_shown(), false)
}

fn contents_hidden(store: PlaylistsStore) -> bool {
    store
        .read_screen(|s| s.layer() != Layer::List || s.editing().is_some())
        .unwrap_or(false)
}

pub(crate) fn layer(
    store: PlaylistsStore,
    kit: Kit,
    touch: TouchHook,
    covered: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let entry = computed(move || store.editing_meta());
    let size = Scale::new();
    let only = computed(move || store.read_screen(|s| s.opened_for().is_some()));
    dynamic(move || match only.get() {
        None => view(),
        // Opened for one task: its sheet over what opened it.
        Some(true) => untracked(move || {
            view()
                .test_id("playlists-task")
                .absolute()
                .inset_0()
                .child(sheet(store, kit, touch, size))
                .child(dynamic(move || {
                    let shown = entry.get();
                    untracked(move || match shown {
                        Some((kind, prefilled)) => edit_sheet(store, kit, touch, kind, prefilled),
                        None => view(),
                    })
                }))
        }),
        Some(false) => untracked(move || {
            ui_kit::screen_kit(kit, size)
                .test_id("playlists-screen")
                .accessibility_elements_hidden(covered)
                .child(
                    ui_kit::header_kit(
                        kit,
                        touch,
                        size,
                        move || tr("Playlists"),
                        move || {
                            store.close();
                        },
                    )
                    .accessibility_elements_hidden(move || contents_hidden(store)),
                )
                .child(
                    ui_kit::caption(size, move || words::hint(kit.keys_shown(), store.layer()))
                        .accessibility_elements_hidden(move || contents_hidden(store)),
                )
                .child(list(store, kit, touch, size))
                .child(sheet(store, kit, touch, size))
                .child(dynamic(move || {
                    let shown = entry.get();
                    untracked(move || match shown {
                        Some((kind, prefilled)) => edit_sheet(store, kit, touch, kind, prefilled),
                        None => view(),
                    })
                }))
        }),
    })
}

fn yes_no(yes: bool) -> &'static str {
    if yes { tr("Yes") } else { tr("No") }
}

fn list(store: PlaylistsStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    let rows = element_ref();
    let count = move || store.read_screen(|s| s.items().len()).unwrap_or(0);
    let focused_index = computed(move || {
        store
            .read_screen(|s| s.items().iter().position(|i| *i == s.focus()))
            .flatten()
    });
    effect(move || {
        if let Some(i) = focused_index.get()
            && kit.keys_shown()
        {
            rows.scroll_to_index(i as u32, percentage(0.5), px(0.0), false);
        }
    });
    let all_index = computed(move || {
        store
            .read_screen(|s| {
                s.items()
                    .iter()
                    .position(|item| *item == Item::AllPlaylists)
            })
            .flatten()
    });
    // A cell is reused for other positions; its handlers and test ID must follow.
    nsh_core::element::list(count, move |at| {
        dynamic(move || {
            let index = at.index();
            let is_all = all_index.get() == Some(index);
            untracked(move || row(store, kit, touch, size, index, focused_index, is_all))
        })
    })
    .test_id("playlists-list")
    .accessibility_elements_hidden(move || contents_hidden(store))
    .estimated_item_size(list_rows::pitch(size, ROW_THREE))
    .element_ref(&rows)
    .flex_1()
}

fn row(
    store: PlaylistsStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    index: usize,
    focused_index: Memo<Option<usize>>,
    is_all: bool,
) -> impl IntoElement {
    let playlist = move || {
        store
            .read_screen(|s| s.rows().get(index).cloned())
            .flatten()
    };
    let item = move || {
        store
            .read_screen(|s| s.items().get(index).copied())
            .flatten()
    };
    let refreshing = move || {
        store.read_library(|lib| {
            lib.activity
                .values()
                .filter(|act| {
                    matches!(
                        act,
                        PlaylistActivity::Running(_) | PlaylistActivity::Checking(_)
                    )
                })
                .count()
        })
    };
    let shown = move || {
        store.read_library(|lib| {
            playlist().is_some_and(|p| !lib.all && lib.shown == Some(p.id))
                || (item() == Some(Item::AllPlaylists) && lib.all)
        })
    };
    let status = move || match (playlist(), item()) {
        (Some(p), _) => {
            let act = store.read_library(|lib| lib.activity.get(&p.id).copied());
            words::status(&p, act, store.now_unix(), |u| store.local_offset_minutes(u))
        }
        (None, Some(Item::RefreshAll)) => (words::refreshing(refreshing()), false),
        _ => (String::new(), false),
    };
    let title = move || match (playlist(), item()) {
        (Some(p), _) => p.name,
        (None, Some(Item::RefreshAll)) => tr("Refresh all playlists").to_owned(),
        (None, Some(Item::AllPlaylists)) => tr("All playlists").to_owned(),
        _ => tr("+ Add playlist").to_owned(),
    };
    let summary = move || match (playlist(), item()) {
        (Some(p), _) => words::summary(&p),
        (None, Some(Item::RefreshAll)) => {
            tr("Each one downloads again; the one on screen updates in place").to_owned()
        }
        (None, Some(Item::AllPlaylists)) => tr("Browse enabled playlists together").to_owned(),
        _ => tr("M3U link or file, Xtream Codes login, Stalker portal").to_owned(),
    };
    let mark = move || mark(kit, focused_index.get() == Some(index));
    list_rows::row(size, ROW_THREE, mark)
        .test_id(if is_all {
            "playlists-all"
        } else {
            "playlist-row"
        })
        .flex_row()
        .items_center()
        .justify_start()
        .gap(move || size.px(14.0))
        .on_press(move || {
            touch.notify();
            if let Some(tapped) = item() {
                store.tap(tapped);
            }
        })
        .child(
            view()
                .w(move || size.px(8.0))
                .h(move || size.px(40.0))
                .rounded(px(4.0))
                .bg(move || {
                    if shown() {
                        rgb(kit.with_theme(|t| {
                            if mark() == Mark::Focused {
                                t.accent.main
                            } else {
                                t.accent.light
                            }
                        }))
                    } else {
                        tint(WHITE, 0)
                    }
                }),
        )
        .child(
            view()
                .flex_1()
                .child(ui_kit::label(size, title).text_color(move || mark().text()))
                .child(ui_kit::detail(size, summary).text_color(move || mark().secondary()))
                .child(
                    ui_kit::caption(size, move || status().0)
                        .number_of_lines(1)
                        .text_color(move || match (status().1, mark()) {
                            (true, Mark::Focused) => rgb(ui_kit::ERROR_FOCUSED),
                            (true, _) => rgb(ERROR),
                            (false, m) => m.secondary(),
                        }),
                ),
        )
        .child(
            ui_kit::caption(size, move || if shown() { tr("On screen") } else { "" }).text_color(
                move || match mark() {
                    Mark::Focused => Mark::Focused.text(),
                    _ => rgb(kit.with_theme(|t| t.accent.light)),
                },
            ),
        )
}

/// The open sheet (actions or delete confirmation) over the list; rebuilt
/// only when another sheet opens.
fn sheet(store: PlaylistsStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    let open = computed(move || match store.read_screen(|s| s.layer()) {
        Some(Layer::Actions { id, .. }) => Some(Sheet::Actions(id)),
        Some(Layer::Confirm { id, .. }) => Some(Sheet::Confirm(id)),
        Some(Layer::Details { id }) => Some(Sheet::Details(id)),
        Some(Layer::List) | None => None,
    });
    dynamic(move || {
        let shown = open.get();
        untracked(move || match shown {
            Some(Sheet::Actions(id))
                if matches!(
                    store.read_screen(|s| s.opened_for()).flatten(),
                    Some(Only::Actions { .. } | Only::GuideActions | Only::Management)
                ) =>
            {
                backdrop(
                    store,
                    touch,
                    actions_card(store, kit, touch, size, id).into_element(),
                )
                .items_end()
            }
            Some(Sheet::Actions(id)) => backdrop(
                store,
                touch,
                actions_card(store, kit, touch, size, id).into_element(),
            ),
            Some(Sheet::Confirm(id)) => backdrop(
                store,
                touch,
                confirm_card(store, kit, touch, size, id).into_element(),
            ),
            Some(Sheet::Details(id)) => backdrop(
                store,
                touch,
                details_card::details_card(store, kit, touch, size, id).into_element(),
            ),
            None => view(),
        })
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sheet {
    Actions(SourceId),
    Confirm(SourceId),
    Details(SourceId),
}

fn backdrop(store: PlaylistsStore, touch: TouchHook, card: AnyElement) -> View {
    view()
        .accessibility_elements_hidden(move || store.editing_meta().is_some())
        .absolute()
        .inset_0()
        .items_center()
        .justify_center()
        .child(
            view()
                .absolute()
                .inset_0()
                .bg(tint(0x000000, 0xA0))
                .on_press(move || {
                    touch.notify();
                    store.dismiss();
                }),
        )
        .child(card)
}

fn card(kit: Kit, size: Scale) -> View {
    ui_kit::card_kit(kit, size, CARD_W)
        .gap(move || size.px(6.0))
        // Taps on the card stay on it.
        .on_press(|| {})
}

fn actions_card(
    store: PlaylistsStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    id: SourceId,
) -> impl IntoElement {
    let playlist = move || store.read_screen(|s| s.row(id).cloned()).flatten();
    let running = move || {
        matches!(
            store.read_library(|lib| lib.activity.get(&id).copied()),
            Some(PlaylistActivity::Running(_) | PlaylistActivity::Checking(_))
        )
    };
    let task = store.read_screen(|s| s.opened_for()).flatten();
    let guide = task == Some(Only::GuideActions);
    let contextual = guide || matches!(task, Some(Only::Actions { .. }));
    let side_panel = contextual || task == Some(Only::Management);
    let acts = computed(move || store.read_screen(|s| s.acts(id)).unwrap_or_default());
    let notice = move || store.read_screen(|s| s.notice()).flatten();
    let act_row = move |act: Act| {
        let focused = move || store.layer() == Layer::Actions { id, focus: act };
        let label = move || {
            let shown = store.read_library(|lib| lib.shown == Some(id));
            let kind = playlist().map(|p| p.kind);
            match (act, playlist()) {
                (Act::Rename, _) if guide => tr("Rename playlist").to_owned(),
                (Act::Delete, _) if guide => tr("Delete playlist").to_owned(),
                (Act::Hide, _) if guide => tr("Hide playlist").to_owned(),
                (Act::Refresh, _) if guide && !running() => tr("Refresh Now").to_owned(),
                (Act::ChooseFile, Some(p)) => {
                    words::choose_file(p.linked, store.playlist_files_available()).to_owned()
                }
                (Act::RefreshInterval, Some(p)) => {
                    let every = match p.policy.refresh_seconds {
                        0 => tr("Off").to_owned(),
                        n => trf(
                            "{count, plural, one {every hour} other {every # hours}}",
                            &[("count", (n / 3600).into())],
                        ),
                    };
                    trf(
                        "Automatic refresh: {interval}",
                        &[("interval", (&every).into())],
                    )
                }
                (Act::PlaylistOrder, _) => {
                    let method = store.playlist_sort_label();
                    trf("Playlist order: {method}", &[("method", (&method).into())])
                }
                (Act::GroupOrder, _) => store.group_order_label(id),
                (Act::RefreshOnStart, Some(p)) => trf(
                    "Refresh on startup: {answer}",
                    &[("answer", yes_no(p.policy.refresh_on_start).into())],
                ),
                (Act::OnDemand, Some(_)) => trf(
                    "Movies and series: {answer}",
                    &[("answer", yes_no(store.on_demand_enabled(id)).into())],
                ),
                _ => words::act(act, kind, shown, running()).to_owned(),
            }
        };
        let color = if act == Act::Delete { ERROR } else { WHITE };
        ui_kit::action_kit(kit, touch, size, label, focused, color, move || {
            store.act(id, act);
        })
    };
    let panel = if side_panel {
        view()
            .test_id(if contextual {
                "playlist-menu-panel"
            } else {
                "playlist-management-panel"
            })
            .h(percentage(1.0))
            .w(move || size.px(400.0))
            .max_w(percentage(1.0))
            .pt_safe_area()
            .px(move || size.px(12.0))
            .py(move || size.px(16.0))
            .gap(move || size.px(6.0))
            .bg(move || rgb(kit.with_theme(|t| t.background.panel)))
            .on_press(|| {})
    } else {
        card(kit, size)
    };
    panel
        .child(
            ui_kit::title(size, move || playlist().map(|p| p.name).unwrap_or_default())
                .role(AccessibilityRole::Header),
        )
        .child(ui_kit::body(size, move || {
            playlist().map(|p| words::summary(&p)).unwrap_or_default()
        }))
        .child(
            ui_kit::body(size, move || {
                playlist()
                    .map(|p| words::guide_line(&p))
                    .unwrap_or_default()
            })
            .number_of_lines(1),
        )
        .child(
            ui_kit::body(size, move || notice().map_or("", words::notice))
                .text_color(rgb(ERROR))
                .h(move || size.px(if notice().is_some() { 22.0 } else { 0.0 })),
        )
        .child(view().h(move || size.px(6.0)))
        .child({
            let rows = element_ref();
            effect(move || {
                if let Layer::Actions { focus, .. } = store.layer()
                    && let Some(at) = acts.with(|items| items.iter().position(|a| *a == focus))
                {
                    rows.scroll_to_index(at as u32, percentage(0.5), px(0.0), false);
                }
            });
            let list = nsh_core::element::list(
                move || acts.with(Vec::len),
                move |at| {
                    dynamic(move || {
                        let act = acts.with(|items| items.get(at.index()).copied());
                        untracked(move || act.map_or_else(view, act_row))
                    })
                },
            )
            .test_id("playlist-actions-list")
            .estimated_item_size(list_rows::pitch(size, list_rows::ROW))
            .element_ref(&rows);
            if side_panel {
                list.flex_1()
            } else {
                list.h(move || size.px(360.0))
            }
        })
}

fn confirm_card(
    store: PlaylistsStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    id: SourceId,
) -> impl IntoElement {
    let copy = computed(move || {
        store
            .read_screen(|s| {
                let p = s.row(id)?;
                let shown = store.read_library(|lib| !lib.all && lib.shown == Some(id));
                let next = shown
                    .then(|| store.next_playlist_after_deletion(id))
                    .flatten();
                Some((
                    trf("Delete “{name}”?", &[("name", (&p.name).into())]),
                    words::delete_consequences(
                        p,
                        next.as_deref(),
                        s.rows().iter().any(|row| row.id != id),
                    ),
                ))
            })
            .flatten()
            .unwrap_or_default()
    });
    let focused = move |delete: bool| move || store.layer() == Layer::Confirm { id, delete };
    card(kit, size)
        .test_id("playlist-delete-confirmation")
        .child(ui_kit::title(size, move || {
            copy.with(|copy| copy.0.clone())
        }))
        .child(ui_kit::body(size, move || copy.with(|copy| copy.1.clone())))
        .child(view().h(move || size.px(8.0)))
        .child(ui_kit::action_kit(
            kit,
            touch,
            size,
            tr("Keep it"),
            focused(false),
            WHITE,
            move || store.confirm(id, false),
        ))
        .child(ui_kit::action_kit(
            kit,
            touch,
            size,
            tr("Delete"),
            focused(true),
            ERROR,
            move || store.confirm(id, true),
        ))
}

/// The text sheet for a rename, a User-Agent or a provider detail; made
/// when entry starts.
fn edit_sheet(
    store: PlaylistsStore,
    kit: Kit,
    touch: TouchHook,
    kind: EditKind,
    prefilled: bool,
) -> View {
    let mut masked = false;
    let (label, placeholder, url) = match kind {
        EditKind::Rename => (tr("Playlist name"), tr("How the playlist is listed"), false),
        EditKind::UserAgent => (
            tr("User-Agent"),
            tr("Empty: the app's own; some providers ask for a particular one"),
            false,
        ),
        EditKind::Param(p) => {
            masked = p.field().is_masked(Shown::Typing);
            (
                words::param(p),
                if p == details::Param::Password
                    && store
                        .read_screen(|screen| {
                            screen.details().is_some_and(|form| {
                                form.kind() == iptv_providers::model::SourceKind::Emby
                            })
                        })
                        .unwrap_or(false)
                {
                    crate::kit::wizard_words::emby_password_hint()
                } else {
                    words::param_placeholder(p, prefilled)
                },
                p.is_link(),
            )
        }
    };
    panel_kit(
        kit,
        touch,
        KitSheet {
            label: label.to_owned(),
            placeholder,
            keyboard: if url {
                KeyboardType::Url
            } else {
                KeyboardType::Default
            },
            masked,
            current: Rc::new(move || {
                store
                    .read_screen(|s| s.editing().map(|e| e.text.clone()))
                    .flatten()
                    .unwrap_or_default()
            }),
            note: Rc::new(String::new),
            set: Rc::new(move |text: &str| store.set_edit_text(text)),
            done: Rc::new(move || store.commit_edit()),
            cancel: Rc::new(move || store.cancel_edit()),
        },
    )
}
