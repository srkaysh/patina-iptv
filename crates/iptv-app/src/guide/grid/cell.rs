//! One program cell of a guide row: a rounded box at its minutes in the
//! row's band with its title, colored by the focus.
//!
//! Kept cheap for the keys, which move the focus many times a second on a
//! TV box (`tests/app/guide_scroll_cost.rs`):
//!
//! - a cell reads its row's focus only ([`RowFocus`]): a move re-runs the
//!   cells of the two rows it leaves and enters;
//! - a slot without a program is invisible, so the platform does not
//!   draw it (a row has [`super::MAX_CELLS`] slots, most rows use a few);
//! - a past program the row cannot replay is dimmed by colors mixed
//!   with the window's, as the dimmed group would show on it, rather than
//!   by the view's opacity, which Android draws through an offscreen layer
//!   per cell (over full-screen video, where the guide is translucent,
//!   the opacity stays).

use nsh_core::prelude::*;
use nsh_core::{TouchEvent, TouchPhase};

use super::pan::Pan;
use crate::kit::facts::{Kit, TouchHook};
use crate::kit::guide_appearance::{self as appearance, CELL_GAP, CELL_H, Look};
use crate::kit::scale::Scale;
use crate::stores::guide::{GuideCommand, GuideStore};
use iptv_core::guide::{Listing, Program, floor_of};

/// What a row's cells read of the focus: the focused program's start
/// when the row has it (`None` otherwise), and whether the row has it.
#[derive(Clone, Copy)]
pub(super) struct RowFocus {
    pub start: Memo<Option<i32>>,
    pub lit: Memo<bool>,
    pub selected: Memo<Option<i32>>,
}

type CellContent = (
    Memo<Vec<Program>>,
    Memo<Option<usize>>,
    Memo<Option<String>>,
);

/// A timeline slot can display a different program before a hold fires.
/// Keep only the pressed content, without retaining the catalog.
#[derive(PartialEq, Eq)]
struct HeldProgram {
    channel: iptv_core::live::ChannelTarget,
    epoch: i64,
    program: Program,
    listing: Option<Listing>,
    // A correction can change seconds without changing the displayed minutes.
    occurrence: Option<iptv_guide::playback::Archive>,
}

impl HeldProgram {
    fn capture(
        catalog: &dyn iptv_core::guide::Schedule,
        channel: usize,
        program: Program,
    ) -> Option<Self> {
        Some(Self {
            channel: iptv_guide::combined::capture_live(catalog, channel)?,
            epoch: catalog.epoch_unix(),
            program,
            listing: catalog.listing(channel, program),
            occurrence: iptv_guide::combined::listing_window(catalog, channel, program.start),
        })
    }
}

enum Hold {
    Idle,
    Pressed(Box<HeldProgram>),
    Canceled,
}

pub(super) fn cell(
    store: GuideStore,
    (kit, touch): (Kit, TouchHook),
    (_at, i): (Position, usize),
    (programs, channel, key): CellContent,
    focus: RowFocus,
    now: Memo<i32>,
    (pan, size): (Pan, Scale),
) -> impl IntoElement {
    let program = move || {
        let program = programs.with(|ps| ps.get(i).copied())?;
        if store.facts().game_guide.is_some() {
            let channel = channel.get()?;
            if !(store.hooks().game_guide_includes)(channel, program) {
                return None;
            }
        }
        Some(program)
    };
    let empty = move || program().is_none() || channel.get().is_none();
    let geometry = move || {
        program().map_or((0.0, 0.0), |p: Program| {
            // At rest a cell starts at the window's edge, so its title
            // shows; its place is in the band, which slides.
            let base = pan.band().base;
            let (start, end) = (p.start.max(pan.clip()), p.end.min(base + pan.minutes()));
            let scale = pan.scale();
            (
                (start - base) as f32 * scale,
                (end - start).max(0) as f32 * scale,
            )
        })
    };
    // A memo each: the colors below re-run when one changes, not on every
    // change of what they are made from.
    let look = computed(move || match program() {
        // An unused slot never follows focus. Restyling invisible cells on
        // every row move wastes the same native work as a visible program.
        None => Look::Rest,
        Some(p) if focus.start.get() == Some(p.start) && kit.keys_shown() => Look::Focused,
        _ if focus.lit.get() => Look::Lit,
        _ => Look::Rest,
    });
    let dim = computed(move || match (program(), channel.get()) {
        (Some(p), Some(ch)) => {
            let now = now.get();
            p.end <= now && !(store.hooks().in_archive)(ch, p, now)
        }
        _ => false,
    });
    let colors = computed(move || {
        let overlay = crate::guide::panels::overlay_alpha(store);
        let (g, window) = kit.with_theme(|t| (t.guide(), t.background.window));
        appearance::colors(look.get(), dim.get(), &g, window, overlay)
    });
    let title = computed(move || {
        // Equal program minutes on new data still re-read the title.
        (store.hooks().guide_data)();
        match (channel.get(), program()) {
            (Some(ch), Some(p)) => (store.hooks().catalog)().listing(ch, p),
            _ => None,
        }
    });
    let live = move || {
        title.with(|title| matches!(title, Some(Listing::Live(_))))
            && program().is_some_and(|p| {
                let now = now.get();
                p.start <= now && now < p.end
            })
    };
    let program_text = move || match (channel.get(), program()) {
        (Some(ch), Some(p)) => format!(
            "{}{}",
            (store.hooks().recording_badge)(ch, p),
            crate::kit::listing_labels::history_title(
                crate::kit::listing_labels::listing(title.get()),
                store.list_entry() == iptv_presentation::lists::RECENT,
            )
        ),
        _ => String::new(),
    };
    let title_text = move || {
        let title = program_text();
        if live() {
            format!("● {title}")
        } else {
            title
        }
    };
    let label = move || {
        let title = program_text();
        if live() {
            format!("{} · {title}", crate::kit::i18n::tr("Live"))
        } else {
            title
        }
    };
    let is_selected = move || match program() {
        Some(p) => focus.selected.get() == Some(p.start),
        None => false,
    };
    let focus_program = move |p: Program| {
        let view = (store.hooks().list_view)();
        let Some(row) = super::tapped_row(&view, key.get_untracked().as_deref()) else {
            return false;
        };
        if p.end <= floor_of(&view, row, now.get_untracked()) {
            return false;
        }
        (store.hooks().forgo_preview)();
        store.command(GuideCommand::Tap {
            row,
            minute: p.start,
            view,
        });
        true
    };
    let held = stored(Hold::Idle);
    let capture = move || {
        let p = program()?;
        let catalog = (store.hooks().catalog)();
        HeldProgram::capture(&*catalog, channel.get_untracked()?, p).map(Box::new)
    };
    let open_actions = move |p: Program| {
        touch.notify();
        if focus_program(p) {
            (store.hooks().open_timeline_context)();
        }
    };
    let open_current = move || {
        if let Some(p) = program() {
            open_actions(p);
        }
    };
    let begin = move || capture().map_or(Hold::Canceled, Hold::Pressed);
    appearance::program_cell(size)
        .test_id("guide-program")
        .accessible(true)
        .role(AccessibilityRole::Cell)
        .accessibility_state(move || AccessibilityState {
            selected: is_selected(),
            ..Default::default()
        })
        .label(label)
        // Scroll views can delay PressDown. Remember the first touch before
        // that delay, and use PressDown for hosts that only send presses.
        .on_touch(move |event: &TouchEvent| match event.phase {
            TouchPhase::Start => held.with(|slot| {
                // Android keeps the original timer running on another finger.
                *slot = if event.points.len() == 1 {
                    begin()
                } else {
                    Hold::Canceled
                };
            }),
            // A second finger may lift before the delayed PressDown.
            TouchPhase::End if event.points.iter().any(|point| !point.changed) => {
                held.with(|slot| *slot = Hold::Canceled)
            }
            TouchPhase::Cancel | TouchPhase::End => held.with(|slot| *slot = Hold::Idle),
            TouchPhase::Move => {}
        })
        .on_press_down(move || {
            held.with(|slot| {
                if matches!(slot, Hold::Idle) {
                    *slot = begin();
                }
            })
        })
        .on_press_up(move || held.with(|slot| *slot = Hold::Idle))
        .on_long_press(move || {
            let Hold::Pressed(pressed) = held.with(|slot| std::mem::replace(slot, Hold::Idle))
            else {
                return;
            };
            let Some(ch) = channel.get_untracked() else {
                return;
            };
            let p = pressed.program;
            let hooks = store.hooks();
            let catalog = (hooks.catalog)();
            if key.get_untracked().as_ref() != Some(&pressed.channel.key)
                || !programs.with_untracked(|ps| ps.contains(&p))
                || catalog.program_at(ch, p.start) != p
                || HeldProgram::capture(&*catalog, ch, p).as_ref() != Some(&pressed)
                || (store.facts().game_guide.is_some() && !(hooks.game_guide_includes)(ch, p))
            {
                return;
            }
            open_actions(p);
        })
        .on_context_menu(move |_: &nsh_core::ContextMenuEvent| open_current())
        // Accessibility long clicks have no preceding touch to validate.
        .accessibility_actions(move || {
            vec![nsh_core::AccessibilityActionDef {
                name: "longpress".into(),
                label: Some(crate::kit::i18n::tr("More options").into()),
            }]
        })
        .on_accessibility_action(move |action: &str| {
            if action == "longpress" {
                open_current();
            }
        })
        .absolute()
        .top(move || {
            px(
                ((crate::kit::guide_appearance::channel_row_height(size) - size.whole(CELL_H))
                    / 2.0)
                    .floor(),
            )
        })
        .left(move || px(geometry().0 + size.of(CELL_GAP) / 2.0))
        .w(move || px((geometry().1 - size.of(CELL_GAP)).max(0.0)))
        .opacity(move || if empty() { 0.0 } else { colors.get().2 })
        .style_when(empty, |s| s.invisible())
        .bg(move || rgba(colors.get().0))
        .on_press(move || {
            let Some(p) = program() else { return };
            touch.notify();
            if crate::IOS {
                (store.hooks().settle_list)();
            }
            if super::closed_columns(store) {
                return;
            }
            if focus_program(p) {
                (store.hooks().watch_focused)();
            }
        })
        .child(appearance::program_title(size, title_text).text_color(move || rgba(colors.get().1)))
}
