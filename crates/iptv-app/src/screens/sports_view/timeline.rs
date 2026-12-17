//! All rows use the same timeline coordinates and common guide chrome.

use iptv_core::sports::leagues::GameNoun;
use iptv_core::sports::{Event, EventKey, EventStatus, Interval, Team};
use iptv_presentation::sports::{
    Absence, AbsenceReason, Coverage, RowKey, Timeline, fit_timeline_matchup, team_code,
    team_short_name,
};
use nsh_core::prelude::*;

use super::hub_event_time;
use crate::kit::facts::{Kit, TouchHook};
use crate::kit::fonts::{
    CELL_TITLE, CHANNEL, CONDENSED, MEDIUM, RULER, SANS, text_size_to_fit, text_width,
};
use crate::kit::guide_appearance::{self as look, Look};
use crate::kit::i18n::tr;
use crate::kit::list_rows::ROW;
use crate::kit::scale::{Scale, tv_hint_size};
use crate::kit::sports_words;
use crate::stores::sports::{Pane, SportsControl, SportsStore};
use crate::theme::{BRIGHT_TEXT, with_alpha};

const TEAM_WIDTH: f32 = 310.0;
const MAX_TEAM_WIDTH_FRACTION: f32 = 0.48;
const MINUTE: i64 = 60;
const VIEW_SECONDS: f32 = 4.0 * 60.0 * 60.0;
const TICK_STEP: i64 = 30 * MINUTE;
const CELL_PADDING: f32 = 14.0;
const DRAG_SLOP: f32 = 8.0;
/// A game narrower than this on screen shows as an edge chip.
const CHIP_BELOW: f32 = 150.0;
const WHEEL_PAD: f32 = 20_000.0;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Cell {
    event: Event,
    lane: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TeamRow {
    key: RowKey,
    team: Option<Team>,
    cells: Vec<Cell>,
    lanes: usize,
    absence: Option<Absence>,
    /// The nearest game before and after the visible hours (or too narrow
    /// to read), shown as a chip at that edge.
    chips: [Option<Event>; 2],
}

impl TeamRow {
    /// `shown` says whether a game is wide enough on screen to read; the
    /// others become chips at the edge nearer them (`middle` divides).
    fn build(
        store: SportsStore,
        events: &[Event],
        absences: &[Absence],
        shown: impl Fn(&Event) -> bool,
        middle: i64,
        viewport: Viewport,
        size: Scale,
    ) -> Vec<Self> {
        let touch = crate::kit::ui_kit::touch_surface();
        store
            .rows(events, absences)
            .into_iter()
            .map(|row| {
                let (visible, hidden): (Vec<&Event>, Vec<&Event>) =
                    row.events.iter().copied().partition(|event| shown(event));
                let before = hidden
                    .iter()
                    .filter(|event| event.interval.is_some_and(|i| i.start() < middle))
                    .max_by_key(|event| event.interval.map(Interval::start))
                    .map(|event| (*event).clone());
                let after = hidden
                    .iter()
                    .filter(|event| event.interval.is_some_and(|i| i.start() >= middle))
                    .min_by_key(|event| event.interval.map(Interval::start))
                    .map(|event| (*event).clone());
                let chip_edges = [before.is_some(), after.is_some()];
                let mut ends = Vec::new();
                let mut touch_ends = Vec::new();
                let cells = visible
                    .into_iter()
                    .enumerate()
                    .map(|(at, event)| {
                        let lane = match event.interval {
                            interval if touch => {
                                let (left, width) =
                                    cell_geometry(viewport, interval, at, size, chip_edges);
                                if width > 0.0 {
                                    lane_for(&mut touch_ends, left, left + width)
                                } else {
                                    0
                                }
                            }
                            // Projected games for a team share one timeline lane.
                            Some(_) if matches!(&row.key, RowKey::Team(_)) => 0,
                            Some(interval) => lane_for(&mut ends, interval.start(), interval.end()),
                            None => at / 3,
                        };
                        Cell {
                            event: event.clone(),
                            lane,
                        }
                    })
                    .collect::<Vec<_>>();
                let lanes = cells
                    .last()
                    .map_or(0, |cell| cell.lane + 1)
                    .max(ends.len())
                    .max(touch_ends.len())
                    .max(1);
                Self {
                    key: row.key,
                    team: row.team.cloned(),
                    cells,
                    lanes,
                    absence: row.absence.cloned(),
                    chips: [before, after],
                }
            })
            .collect()
    }
}

fn lane_for<T: PartialOrd + Copy>(ends: &mut Vec<T>, start: T, end: T) -> usize {
    if let Some(lane) = ends.iter().position(|prior_end| *prior_end <= start) {
        ends[lane] = end;
        lane
    } else {
        let lane = ends.len();
        ends.push(end);
        lane
    }
}

#[derive(Clone, Copy)]
struct Viewport {
    projection: Memo<Timeline>,
    width: Signal<f32>,
    offset: Signal<f32>,
    grid_width: Signal<f32>,
    team_width: Memo<Points>,
    follow_now: Stored<bool>,
}

impl Viewport {
    fn new(projection: Memo<Timeline>, size: Scale) -> Self {
        let grid_width = signal(0.0_f32);
        let team_width = computed(move || {
            let desired = size.text_scaled(TEAM_WIDTH);
            let available = grid_width.get();
            if available > 0.0 {
                let column = desired.min(available * MAX_TEAM_WIDTH_FRACTION);
                // Leave a full game target between two arrows even in split view.
                let room = 2.0 * chip_inset(size) + crate::kit::ui_kit::TOUCH;
                px(column.min((available - room).max(0.0)))
            } else {
                px(desired)
            }
        });
        Self {
            projection,
            width: signal(0.0),
            offset: signal(0.0),
            grid_width,
            team_width,
            follow_now: stored(false),
        }
    }

    fn scale(self) -> f32 {
        self.width.get() / VIEW_SECONDS
    }

    /// The instant at `x`, or where the schedule resumes after a gap.
    fn instant_at(self, x: f32) -> i64 {
        self.projection.with(|projection| {
            let scale = self.scale().max(f32::EPSILON);
            let offset = ((self.offset.get() + x) / scale) as i64;
            projection
                .instant(offset)
                .or_else(|| {
                    projection.breaks().find_map(|gap| {
                        (projection.offset(gap.end())? >= offset).then_some(gap.end())
                    })
                })
                .unwrap_or_else(|| projection.window().start())
        })
    }

    fn position(self, at: i64) -> Option<f32> {
        let offset = self.projection.with(|timeline| timeline.offset(at))? as f32;
        Some(offset * self.scale() - self.offset.get())
    }

    fn timed_cell(self, interval: Interval, width: f32, gap: f32) -> (f32, f32) {
        let (start, end) = self.projection.with(|timeline| {
            (
                interval.start().max(timeline.window().start()),
                interval.end().min(timeline.window().end()),
            )
        });
        let (Some(left), Some(right)) = (self.position(start), self.position(end)) else {
            return (0.0, 0.0);
        };
        clip_cell(left, right, width, gap)
    }

    fn move_to(self, offset: f32) {
        let limit = self.projection.with(|timeline| timeline.duration()) as f32 * self.scale()
            - self.width.get();
        self.offset.set(offset.clamp(0.0, limit.max(0.0)));
    }
}

pub(super) fn grid(
    store: SportsStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
) -> impl IntoElement {
    let group = computed(move || store.focus().group);
    let events = computed(move || group.with(|group| store.group_events(group)));
    let timeline = computed(move || store.timeline_facts());
    let projection = computed(move || {
        events.with(|events| {
            Timeline::new(
                timeline.get().window,
                store.now(),
                Coverage::ListedGames,
                events,
            )
        })
    });
    let viewport = Viewport::new(projection, size);
    let absences = computed(move || group.with(|group| store.absences(group)));
    let rows = computed(move || {
        let width = viewport.width.get();
        let gap = size.of(look::CELL_GAP);
        let readable = size.of(CHIP_BELOW);
        let events = events.with(|events| {
            events
                .iter()
                .filter(|event| event.interval.is_some() || width / 3.0 > gap)
                .cloned()
                .collect::<Vec<_>>()
        });
        let middle = viewport.instant_at(width / 2.0);
        // The focused game stays a cell, however little of it shows.
        let focused = store.focus().event;
        let shown = |event: &Event| {
            event.interval.is_none_or(|interval| {
                // A short game that shows whole stays a cell.
                let whole = interval.duration() as f32 * viewport.scale() - gap;
                let seen = viewport.timed_cell(interval, width, gap).1;
                seen > 0.0
                    && (Some(&event.key) == focused.as_ref() || seen + 1.0 >= readable.min(whole))
            })
        };
        absences.with(|rows| TeamRow::build(store, &events, rows, shown, middle, viewport, size))
    });
    let list_ref = element_ref();
    let previous = stored(None);
    effect(move || {
        let focus = store.focus();
        // Vertical traversal preserves the preferred time in the store. Reveal
        // the selected game itself when its team plays at a different time.
        let anchor = events.with(|events| {
            events
                .iter()
                .find(|event| Some(&event.key) == focus.event.as_ref())
                .and_then(|event| event.interval)
                .filter(|interval| !interval.contains(focus.anchor))
                .map_or(focus.anchor, Interval::start)
        });
        let position = projection.with(|projection| projection.offset(anchor));
        let w = viewport.width.get();
        if w <= 0.0 {
            return;
        }
        let facts = timeline.get();
        let (generation, target) = (facts.pan_generation, facts.pan_target);
        // A corrected kickoff or end time does not move the selection.
        let at = (
            focus.group.clone(),
            generation,
            focus.row.clone(),
            focus.event.clone(),
        );
        let (group_changed, reset, moved) = previous.with(|last| {
            last.replace(at).map_or(
                (true, target == Some(focus.anchor), false),
                |(group, prior_generation, row, event)| {
                    (
                        group != focus.group,
                        prior_generation != generation,
                        row != focus.row || event != focus.event,
                    )
                },
            )
        });
        // Reproject Now after a resize or schedule update until the viewer navigates.
        if reset || group_changed {
            viewport.follow_now.replace(!reset || target.is_none());
        } else if moved {
            viewport.follow_now.replace(false);
        }
        let follow_now = viewport.follow_now.get();
        untracked(|| {
            let now = projection.with(|p| p.offset(store.now()));
            let anchor = if reset {
                let target = target.and_then(|at| projection.with(|p| p.offset(at)));
                target.or(now).or(position)
            } else if follow_now {
                now.or(position)
            } else {
                position.or(now)
            };
            if let Some(anchor) = anchor {
                let screen = anchor as f32 * viewport.scale() - viewport.offset.get_untracked();
                if follow_now || reset || (kit.keys_shown() && !(0.0..(0.83 * w)).contains(&screen))
                {
                    viewport.move_to(anchor as f32 * viewport.scale() - w * 0.12);
                }
            }
            if (kit.keys_shown() || reset || group_changed)
                && let Some(row) = rows.with(|rows| {
                    rows.iter()
                        .position(|row| Some(&row.key) == focus.row.as_ref())
                })
            {
                list_ref.scroll_to_index(row as u32, percentage(0.5), px(0.0), false);
            }
        });
    });
    let row_views = list(
        move || rows.with(Vec::len),
        move |at| {
            let data = computed(move || rows.with(|rows| rows.get(at.index()).cloned()));
            dynamic(move || {
                data.get()
                    .map(|row| team_row(store, kit, touch, size, viewport, row))
            })
        },
    )
    .estimated_item_size(move || px(lane_height(size)))
    .element_ref(&list_ref)
    .flex_1();
    let now_x = computed(move || viewport.position(store.now()));
    let body = view()
        .test_id("sports-timeline")
        .flex_1()
        .min_h(px(0.0))
        .on_layout(move |bounds: &Bounds<Points>| viewport.grid_width.set(bounds.size.width.0))
        .role(AccessibilityRole::Grid)
        .label(move || super::group_label(&group.get()))
        .child(ruler(store, kit, size, viewport, now_x))
        .child(
            view()
                .flex_1()
                .child(
                    view()
                        .test_id("sports-now-rule")
                        .absolute()
                        .top(px(0.0))
                        .bottom(px(0.0))
                        .left(move || viewport.team_width.get())
                        .right(px(0.0))
                        .overflow_hidden()
                        .pointer_events(PointerEvents::None)
                        .child(
                            view()
                                .absolute()
                                .top(px(0.0))
                                .bottom(px(0.0))
                                .left(move || px(now_x.get().unwrap_or(0.0) - look::NOW_W / 2.0))
                                .w(px(look::NOW_W))
                                .opacity(move || if now_x.get().is_some() { 1.0_f32 } else { 0.0 })
                                .bg(move || rgb(kit.with_theme(|t| t.guide().now_line))),
                        ),
                )
                .child(row_views),
        );
    trackball(viewport, touch, drag(body, viewport, touch))
}

fn ruler(
    store: SportsStore,
    kit: Kit,
    size: Scale,
    viewport: Viewport,
    now_x: Memo<Option<f32>>,
) -> View {
    let separator = move || rgb(kit.with_theme(|t| t.guide().separator));
    let line = move || (RULER * size.text_factor_unit() * 1.25).ceil();
    let step = computed(move || {
        let measure = text_width(size, RULER, SANS, 400);
        let start = store.now().div_euclid(TICK_STEP) * TICK_STEP;
        let widest = (0..48)
            .map(|i| measure(&crate::kit::clock::time_only(start + i * TICK_STEP)))
            .fold(0.0, f32::max);
        tick_step(widest + size.of(look::TICK_INSET) + 1.0, viewport.scale())
    });
    view()
        .flex_row()
        .h(move || px(2.0 * line() + size.of(look::DOT) + look::SEPARATOR_H))
        .child(
            view()
                .w(move || viewport.team_width.get())
                .flex_shrink_0()
                .overflow_hidden()
                .justify_center()
                .px(move || size.px(14.0))
                .border_b(px(look::SEPARATOR_H))
                .border_color(separator)
                .children(
                    [
                        look::ruler_tick(size, move || {
                            crate::kit::clock::date_only(viewport.instant_at(0.0))
                        }),
                        look::ruler_tick(size, move || {
                            format!(
                                "{} · {}",
                                tr("Now"),
                                crate::kit::clock::time_only(store.now())
                            )
                        }),
                    ]
                    .map(|label| {
                        label.text_color(move || rgb(kit.with_theme(|t| t.guide().ruler_date)))
                    }),
                ),
        )
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .on_layout(move |b: &Bounds<Points>| viewport.width.set(b.size.width.0))
                .child(dynamic(move || {
                    let scale = viewport.scale();
                    let inset = size.of(look::TICK_INSET);
                    let width = viewport.width.get();
                    let start = viewport.instant_at(0.0);
                    let (segments, ticks, breaks) = viewport.projection.with(|projection| {
                        ruler_parts(
                            projection,
                            start,
                            viewport.offset.get(),
                            width,
                            scale,
                            step.get(),
                        )
                    });
                    let measure = text_width(size, RULER, SANS, 400);
                    let mut dates = ruler_labels(
                        ticks.iter().filter(|tick| tick.date),
                        width,
                        inset,
                        &measure,
                        crate::kit::clock::date_only,
                    );
                    for date in &mut dates {
                        date.date = true;
                    }
                    let times = ruler_labels(
                        ticks.iter(),
                        width,
                        inset,
                        measure,
                        crate::kit::clock::time_only,
                    );
                    view()
                        .h_full()
                        .children(segments.into_iter().map(move |(left, right)| {
                            view()
                                .absolute()
                                .bottom(px(0.0))
                                .left(px(left))
                                .w(px(right - left))
                                .h(px(look::SEPARATOR_H))
                                .bg(separator)
                        }))
                        .children(breaks.into_iter().map(move |x| {
                            view()
                                .test_id("sports-time-gap")
                                .absolute()
                                .role(AccessibilityRole::Text)
                                .label(|| tr("Schedule gap"))
                                .left(px(x - 3.0))
                                .bottom(px(look::SEPARATOR_H))
                                .flex_row()
                                .gap(px(2.0))
                                .pointer_events(PointerEvents::None)
                                .children((0..2).map(move |_| {
                                    view()
                                        .w(px(2.0))
                                        .h(move || size.px(8.0))
                                        .bg(move || rgb(kit.with_theme(|t| t.guide().ruler_date)))
                                }))
                        }))
                        .children(dates.into_iter().chain(times).map(move |label| {
                            let day = label.date;
                            look::ruler_tick(size, move || label.text.clone())
                                .absolute()
                                .left(px(label.x))
                                .top(move || px(if day { 0.0 } else { line() }))
                                .w(px(label.width))
                        }))
                }))
                .child(
                    view()
                        .absolute()
                        .bottom(px(0.0))
                        .left(px(0.0))
                        .right(px(0.0))
                        .h(move || px(look::SEPARATOR_H + size.of(look::DOT)))
                        .pointer_events(PointerEvents::None)
                        .child(look::now_marker(size, now_x, move || {
                            rgb(kit.with_theme(|t| t.guide().now_line))
                        })),
                ),
        )
}

struct Tick {
    instant: i64,
    x: f32,
    date: bool,
}

struct RulerLabel {
    x: f32,
    width: f32,
    text: String,
    date: bool,
}

fn tick_step(label_width: f32, scale: f32) -> i64 {
    [TICK_STEP, 2 * TICK_STEP, 4 * TICK_STEP]
        .into_iter()
        .find(|step| *step as f32 * scale >= label_width)
        .unwrap_or(4 * TICK_STEP)
}

fn ruler_labels<'a>(
    ticks: impl Iterator<Item = &'a Tick>,
    width: f32,
    inset: f32,
    measure: impl Fn(&str) -> f32,
    format: impl Fn(i64) -> String,
) -> Vec<RulerLabel> {
    let mut end = 0.0;
    ticks
        .filter_map(|tick| {
            let text = format(tick.instant);
            let label_width = measure(&text) + 1.0;
            let x = tick.x + inset;
            if tick.x < 0.0 || x < end || x + label_width > width {
                return None;
            }
            end = x + label_width + inset;
            Some(RulerLabel {
                x,
                width: label_width,
                text,
                date: false,
            })
        })
        .collect()
}

type RulerParts = (Vec<(f32, f32)>, Vec<Tick>, Vec<f32>);

fn ruler_parts(
    projection: &Timeline,
    first: i64,
    offset: f32,
    width: f32,
    scale: f32,
    step: i64,
) -> RulerParts {
    let mut segments = Vec::new();
    let mut ticks = Vec::new();
    let mut breaks = Vec::new();
    if width <= 0.0 || scale <= 0.0 {
        return (segments, ticks, breaks);
    }
    let x = |at| projection.offset(at).unwrap_or(0) as f32 * scale - offset;
    let window = projection.window();
    let mut prior = window.start();
    for (end, resume) in projection
        .breaks()
        .map(|gap| (gap.start(), Some(gap.end())))
        .chain(std::iter::once((window.end(), None)))
    {
        let left = x(prior);
        let right = x(end);
        if left < width && right > 0.0 {
            segments.push((left.max(0.0), right.min(width)));
            let at = prior.max(first.saturating_sub(step));
            if at == prior && prior != window.start() {
                ticks.push(Tick {
                    instant: at,
                    x: left,
                    date: true,
                });
            }
            let local_offset = i64::from(crate::kit::clock::offset_minutes(at)) * MINUTE;
            let mut at = (at + local_offset).div_euclid(step) * step - local_offset + step;
            while at < end {
                let left = x(at);
                if left >= width {
                    break;
                }
                if left >= -step as f32 * scale {
                    let local_day = |instant: i64| {
                        let shift = i64::from(crate::kit::clock::offset_minutes(instant)) * MINUTE;
                        (instant + shift).div_euclid(24 * 60 * MINUTE)
                    };
                    let date = local_day(at - step) != local_day(at);
                    ticks.push(Tick {
                        instant: at,
                        x: left,
                        date,
                    });
                }
                at += step;
            }
        }
        if let Some(resume) = resume {
            let midpoint = (right + x(resume)) / 2.0;
            if (0.0..width).contains(&midpoint) {
                breaks.push(midpoint);
            }
            prior = resume;
        }
    }
    (segments, ticks, breaks)
}

fn team_row(
    store: SportsStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    viewport: Viewport,
    row: TeamRow,
) -> View {
    let key = row.key.clone();
    let selected = computed(move || store.focus().row.as_ref() == Some(&key));
    let (chips, chip_row) = (row.chips.clone(), row.key.clone());
    let name = row.team.as_ref().map(|team| team.name.clone());
    let short_name = row.team.as_ref().map(team_short_name).map(str::to_owned);
    let action_row = stored(row.key.clone());
    let team = stored(row.key.team().cloned());
    let select_team = move || {
        touch.notify();
        action_row.with(|row| store.activate_team(row));
    };
    let team_options = move || {
        touch.notify();
        if let Some(team) = team.with(|team| team.clone()) {
            store.open_team_options(team);
        }
    };
    let logo = row
        .team
        .as_ref()
        .map(|team| team_logo(store, kit, size, team, look::LOGO_W));
    let fallback: fn() -> &'static str = if row.key == RowKey::Unscheduled {
        || tr("Time to be announced")
    } else {
        || tr("Other sports")
    };
    let label = stored(name.unwrap_or_else(|| fallback().to_owned()));
    let short_label = stored(short_name.unwrap_or_else(|| fallback().to_owned()));
    let label_width = signal(0.0_f32);
    let fitted_label = computed(move || {
        label.with(|full| {
            let width = label_width.get();
            if selected.get() || width <= 0.0 {
                return full.clone();
            }
            short_label.with(|short| {
                fit_team_header(full, short, width, text_width(size, CHANNEL, SANS, 400))
            })
        })
    });
    let touch_targets = crate::kit::ui_kit::touch_surface();
    let has_chips = chips.iter().any(Option::is_some);
    let chip_edges = chips.each_ref().map(Option::is_some);
    let has_postponed = row
        .cells
        .iter()
        .any(|cell| cell.event.status == EventStatus::Postponed);
    let row_lane_height = computed(move || lane_height(size).max(game_height(size, has_postponed)));
    let game_lanes = row.lanes;
    let height = move || px(row_lane_height.get() * game_lanes as f32);
    let team_column = view()
        .test_id("sports-team-channel")
        .w(move || viewport.team_width.get())
        .min_h(height)
        .flex_shrink_0()
        .overflow_hidden()
        .px(move || size.px(8.0))
        .gap(move || size.px(10.0))
        .flex_row()
        .items_center()
        .child(when(
            move || game_lanes > 1,
            move || {
                let inset = move || px(cell_inset(size));
                view()
                    .absolute()
                    .top(inset)
                    .bottom(inset)
                    .left(move || size.px(4.0))
                    .right(move || size.px(4.0))
                    .rounded(move || size.px(look::CELL_RADIUS))
                    .bg(move || rgb(kit.with_theme(|t| t.background.panel)))
                    .pointer_events(PointerEvents::None)
            },
        ))
        .child(logo)
        .child(
            text(move || fitted_label.get())
                .test_id("sports-team-name")
                .flex_1()
                .min_w(px(0.0))
                .on_layout(move |bounds: &Bounds<Points>| label_width.set(bounds.size.width.0))
                .font_family(SANS)
                .number_of_lines(move || if selected.get() { 0_u32 } else { 2 })
                .text_overflow(nsh_core::EllipsizeMode::Clip)
                .text_size(move || {
                    if selected.get() {
                        size.text_px(CHANNEL)
                    } else {
                        fitted_label.with(|text| {
                            text_size_to_fit(size, CHANNEL, SANS, 400, text, label_width.get())
                        })
                    }
                })
                .text_color(rgb(BRIGHT_TEXT)),
        );
    let team_column = if team.with(|team| team.is_some()) {
        team_column
            .role(AccessibilityRole::Button)
            .label(move || label.with(|label| label.clone()))
            .on_press(select_team)
            .on_long_press(team_options)
            .on_context_menu(move |_: &nsh_core::ContextMenuEvent| team_options())
    } else {
        team_column
    };
    view()
        .test_id("sports-team-row")
        .min_h(height)
        .flex_row()
        .child(team_column)
        .child(
            view()
                .test_id("sports-team-programs")
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .children(row.cells.into_iter().enumerate().map(move |(index, cell)| {
                    game(
                        store,
                        kit,
                        touch,
                        size,
                        viewport,
                        row_lane_height,
                        selected,
                        row.key.clone(),
                        (index, cell, chip_edges),
                    )
                }))
                .child(
                    row.absence
                        .map(|absence| absence_cell(store, kit, touch, size, selected, absence)),
                )
                .child(has_chips.then(|| {
                    let [before, after] = chips;
                    let end = |event: Option<Event>, after: bool| match event {
                        Some(event) => {
                            edge_chip(store, kit, touch, size, chip_row.clone(), event, after)
                                .style_when(
                                    move || touch_targets,
                                    |style| {
                                        style
                                            .max_w(move || {
                                                px((viewport.width.get() / 2.0 - size.of(4.0))
                                                    .max(0.0))
                                            })
                                            .overflow_hidden()
                                    },
                                )
                        }
                        None => view(),
                    };
                    view()
                        .absolute()
                        .top(px(0.0))
                        .left(px(0.0))
                        .w(move || px(viewport.width.get()))
                        .h(move || px(row_lane_height.get()))
                        .px(move || size.px(4.0))
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .pointer_events(PointerEvents::BoxNone)
                        .child(end(before, false))
                        .child(end(after, true))
                })),
        )
}

fn fit_team_header(full: &str, short: &str, width: f32, measure: impl Fn(&str) -> f32) -> String {
    for name in [full, short] {
        if measure(name) <= width {
            return name.to_owned();
        }
        for (at, _) in name.rmatch_indices(char::is_whitespace) {
            let (first, second) = (name[..at].trim_end(), name[at..].trim_start());
            if !first.is_empty()
                && !second.is_empty()
                && measure(first) <= width
                && measure(second) <= width
            {
                return format!("{first}\n{second}");
            }
        }
    }
    short.to_owned()
}

fn cell_height(size: Scale) -> f32 {
    let height = size
        .whole(look::CELL_H)
        .max(CELL_TITLE * size.text_factor_unit() * 2.4);
    if crate::kit::ui_kit::touch_surface() {
        height.max(crate::kit::ui_kit::TOUCH)
    } else {
        height
    }
}

fn game_height(size: Scale, postponed: bool) -> f32 {
    cell_height(size)
        + if postponed {
            RULER * size.text_factor_unit() * 1.3
        } else {
            0.0
        }
}

fn lane_height(size: Scale) -> f32 {
    size.whole(ROW).max(cell_height(size))
}

fn cell_inset(size: Scale) -> f32 {
    ((lane_height(size) - cell_height(size)) / 2.0).floor()
}

/// An empty schedule cell with the reason and the next known game.
fn absence_cell(
    store: SportsStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    row_selected: Memo<bool>,
    absence: Absence,
) -> View {
    let test_id = match absence.reason {
        AbsenceReason::CertifiedBye => "sports-bye",
        AbsenceReason::NoGame | AbsenceReason::NoGameTonight => "sports-absence",
    };
    let absence = stored(absence);
    let focused = computed(move || {
        row_selected.get() && store.focus().event.is_none() && matches!(store.pane(), Pane::Grid)
    });
    let content = computed(move || absence.with(|absence| store.absence_text(absence)));
    let status = move || content.with(|content| content.reminder.clone());
    let cup = move || content.with(|content| content.cup.clone());
    let cup_selected = move || row_selected.get() && matches!(store.pane(), Pane::ClubGuide);
    let label = move || {
        let text = content.with(|content| content.title.clone());
        let text = status().map_or_else(|| text.clone(), |status| format!("{text} · {status}"));
        absence.with(|absence| {
            if absence.reason == AbsenceReason::NoGameTonight {
                format!("{} · {text}", absence.team.name)
            } else if text.is_empty() {
                absence.team.name.clone()
            } else {
                text
            }
        })
    };
    let primary = view()
        .test_id(test_id)
        .role(AccessibilityRole::Button)
        .label(label)
        .accessibility_state(move || AccessibilityState {
            selected: focused.get(),
            ..Default::default()
        })
        .flex_shrink_0()
        .px(move || size.px(12.0))
        .py(move || size.px(2.0))
        .justify_center()
        .rounded(move || size.px(look::CELL_RADIUS))
        .border(px(1.0))
        .border_color(move || {
            if focused.get() {
                rgb(crate::theme::FOCUSED_CELL)
            } else {
                rgb(kit.with_theme(|t| t.background.alt))
            }
        })
        .bg(move || {
            if focused.get() {
                rgba(with_alpha(crate::theme::FOCUSED_CELL, 0xFF))
            } else {
                rgba(0)
            }
        })
        .on_press(move || {
            touch.notify();
            let row = absence.with(|absence| absence.row_key());
            store.activate_team(&row);
        })
        .child(absence_line(kit, size, focused, move || {
            content.with(|content| content.status.clone())
        }))
        .child(dynamic(move || {
            content
                .with(|content| content.next.clone())
                .map(|next| absence_line(kit, size, focused, move || next.clone()))
        }))
        .child(when(
            move || status().is_some(),
            move || {
                absence_line(kit, size, focused, move || status().unwrap_or_default())
                    .test_id("sports-club-reminder-status")
            },
        ));
    view()
        .min_h(move || px(cell_height(size)))
        .mx(move || size.px(4.0))
        .my(move || px(cell_inset(size)))
        .justify_center()
        .bg(move || rgb(kit.with_theme(|t| t.guide().window)))
        .child(primary)
        .child(when(
            move || cup().is_some(),
            move || cup_line(store, touch, size, absence, cup_selected),
        ))
}

fn absence_line(
    kit: Kit,
    size: Scale,
    focused: Memo<bool>,
    words: impl Fn() -> String + 'static,
) -> Text {
    text(words)
        .font_family(SANS)
        .number_of_lines(1)
        .text_overflow(nsh_core::EllipsizeMode::Tail)
        .text_size(move || tv_hint_size(size.text_px(RULER)))
        .text_color(move || {
            if focused.get() {
                rgb(crate::theme::FOCUSED_TEXT)
            } else {
                rgba(look::colors(Look::Rest, false, &kit.with_theme(|t| t.guide()), 0, None).1)
            }
        })
}

pub(super) fn cup_line(
    store: SportsStore,
    touch: TouchHook,
    size: Scale,
    absence: Stored<Absence>,
    selected: impl Fn() -> bool + Copy + 'static,
) -> View {
    let line = computed(move || absence.with(|absence| store.absence_text(absence).cup));
    let cup = move || {
        line.with(|line| {
            line.as_ref()
                .map_or_else(String::new, |(text, _)| text.clone())
        })
    };
    let available =
        move || line.with(|line| line.as_ref().is_some_and(|(_, available)| *available));
    let visible_cup = computed(move || {
        let label = cup();
        // The translated cup format ends with the station and time, then certainty.
        let Some((listing, certainty)) = label.rsplit_once(" · ") else {
            return (label, None);
        };
        if selected()
            && let Some((listing, channel_time)) = listing.rsplit_once(" · ")
        {
            return (
                format!("{certainty} · {listing}"),
                Some(channel_time.to_owned()),
            );
        }
        (format!("{certainty} · {listing}"), None)
    });
    let style_line = move |line: Text| {
        line.font_family(SANS)
            .number_of_lines(1)
            .text_size(move || tv_hint_size(size.text_px(RULER)))
            .text_overflow(nsh_core::EllipsizeMode::Tail)
            .text_color(move || {
                rgb(if selected() {
                    crate::theme::FOCUSED_TEXT
                } else {
                    BRIGHT_TEXT
                })
            })
    };
    view()
        .test_id("sports-club-cup")
        .role(AccessibilityRole::Button)
        .label(cup)
        .accessibility_state(move || AccessibilityState {
            selected: selected(),
            disabled: !available(),
            ..Default::default()
        })
        .on_press(move || {
            touch.notify();
            absence.with(|absence| store.play_cup(absence));
        })
        .bg(move || {
            if selected() {
                rgb(crate::theme::FOCUSED_CELL)
            } else {
                rgba(0)
            }
        })
        .child(style_line(text(move || {
            visible_cup.with(|(listing, _)| listing.clone())
        })))
        .child(dynamic(move || {
            visible_cup
                .with(|(_, channel_time)| channel_time.clone())
                .map(|details| style_line(text(details)))
        }))
}

pub(super) fn schedule_line_control(
    control: &SportsControl,
    next_schedule: Option<&(iptv_core::sports::LeagueKey, Event)>,
) -> bool {
    matches!(control, SportsControl::Next(key) if next_schedule.is_some_and(|(_, event)| event.key == *key))
}

pub(super) fn next_schedule_line(
    store: SportsStore,
    touch: TouchHook,
    size: Scale,
) -> impl IntoElement {
    dynamic(move || {
        store
            .hub_header()
            .next_schedule
            .and_then(|(league, event)| {
                let date = crate::kit::clock::date_only(event.interval?.start());
                let label = crate::kit::i18n::trf(
                    match GameNoun::for_league(&league.0) {
                        GameNoun::Game => "Next {league} games {date}.",
                        GameNoun::Match => "Next {league} matches {date}.",
                    },
                    &[
                        (
                            "league",
                            crate::kit::sports_words::league_name(&league).into(),
                        ),
                        ("date", date.as_str().into()),
                    ],
                );
                let action = SportsControl::Next(event.key);
                let selected = action.clone();
                Some(
                    super::control(
                        size,
                        touch,
                        move || label.clone(),
                        move || {
                            store.pane() == Pane::Controls(selected.clone())
                                || (store.pane() == Pane::Grid && store.focus().row.is_none())
                        },
                        move || store.control(action.clone()),
                    )
                    .test_id("sports-next-schedule"),
                )
            })
    })
}

fn chip_inset(size: Scale) -> f32 {
    edge_chip_width(size) + size.of(8.0)
}

fn edge_chip_width(size: Scale) -> f32 {
    let width = size.whole(crate::kit::scale::text_room(32.0));
    if crate::kit::ui_kit::touch_surface() {
        width.max(crate::kit::ui_kit::TOUCH)
    } else {
        width
    }
}

/// A game outside the visible hours. Pressing its arrow focuses it and
/// brings it into view.
fn edge_chip(
    store: SportsStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    row: RowKey,
    event: Event,
    after: bool,
) -> View {
    let when = event.interval.map_or_else(String::new, |interval| {
        let start = interval.start();
        let today = crate::kit::clock::date_only(store.now());
        let date = crate::kit::clock::date_only(start);
        let time = crate::kit::clock::time_only(start);
        if date == today {
            time
        } else {
            format!("{date} {time}")
        }
    });
    let label = if after { "›" } else { "‹" };
    let spoken = format!("{} · {when}", super::display_title(store, &event));
    let key = event.key.clone();
    let selected_row = row.clone();
    let selected = computed(move || {
        let focus = store.focus();
        focus.row.as_ref() == Some(&selected_row) && focus.event.as_ref() == Some(&event.key)
    });
    let colors = computed(move || {
        kit.with_theme(|t| {
            if selected.get() && matches!(store.pane(), Pane::Grid) {
                let (bg, fg, _) =
                    look::colors(Look::Focused, false, &t.guide(), t.background.window, None);
                (bg, fg)
            } else {
                (
                    with_alpha(t.background.alt, 255),
                    with_alpha(crate::theme::LIST_TEXT, 255),
                )
            }
        })
    });
    view()
        .test_id("sports-edge-chip")
        .accessibility_state(move || AccessibilityState {
            selected: selected.get(),
            ..Default::default()
        })
        .role(AccessibilityRole::Button)
        .label(spoken)
        .h(move || px(cell_height(size)))
        .w(move || px(edge_chip_width(size)))
        .flex_shrink_0()
        .items_center()
        .px(move || size.px(10.0))
        .justify_center()
        .rounded(move || size.px(look::CELL_RADIUS))
        .bg(move || rgba(colors.get().0))
        .on_press(move || {
            touch.notify();
            if store.focus_event(Some(&row), &key) {
                store.control(SportsControl::Next(key.clone()));
            }
        })
        .child(
            text(label)
                .accessible(false)
                .font_family(SANS)
                .number_of_lines(1)
                .text_size(move || tv_hint_size(size.text_px(crate::kit::fonts::CAPTION)))
                .text_color(move || rgba(colors.get().1)),
        )
}

pub(super) fn team_logo(
    store: SportsStore,
    kit: Kit,
    size: Scale,
    team: &Team,
    minimum_width: f32,
) -> View {
    let dark = computed(move || {
        let cell = kit.with_theme(|theme| theme.guide().cell);
        crate::theme::contrast(cell, 0xFFFFFF) > crate::theme::contrast(cell, 0)
    });
    let logo = store.team_image(team.key.clone(), dark);
    let code = team_code(team);
    let failed = signal(None);
    let source = computed(move || logo().filter(|source| failed.get().as_ref() != Some(source)));
    let has_code = code.is_some();
    let shown = move || has_code || source.get().is_some();
    let badge_width = computed({
        let code = code.clone();
        move || {
            let measure = text_width(size, RULER, SANS, 500);
            let width = code.as_deref().map_or(0.0, measure);
            badge_width(size.of(minimum_width), width, size.of(look::LOGO_PAD))
        }
    });
    look::logo_well(size, shown)
        .w(move || px(if shown() { badge_width.get() } else { 0.0 }))
        .flex_shrink_0()
        .bg(move || rgb(kit.with_theme(|theme| theme.guide().cell)))
        .accessibility_elements_hidden(true)
        .child(dynamic(move || {
            if let Some(source) = source.get() {
                let rejected = source.clone();
                image(source)
                    .test_id("sports-team-logo")
                    .w_full()
                    .h_full()
                    .object_fit(ResizeMode::Contain)
                    .accessible(false)
                    .on_error(move |_: &str| failed.set(Some(rejected.clone())))
                    .into_element()
            } else if let Some(code) = code.clone() {
                text(code)
                    .test_id("sports-team-initials")
                    .number_of_lines(1)
                    .font_family(SANS)
                    .font_weight(MEDIUM)
                    .text_size(move || size.text_px(RULER))
                    .text_color(move || rgb(kit.with_theme(|theme| theme.accent.light)))
                    .into_element()
            } else {
                view().into_element()
            }
        }))
}

fn badge_width(minimum: f32, measured: f32, padding: f32) -> f32 {
    minimum.max(measured + 2.0 * padding + 1.0)
}

#[allow(
    clippy::too_many_arguments,
    reason = "one timeline cell uses shared input, styling and row context"
)]
fn game(
    store: SportsStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    viewport: Viewport,
    row_lane_height: Memo<f32>,
    row_selected: Memo<bool>,
    row: RowKey,
    (index, cell, chip_edges): (usize, Cell, [bool; 2]),
) -> View {
    let interval = cell.event.interval;
    let postponed = cell.event.status == EventStatus::Postponed;
    let height = move || game_height(size, postponed);
    let geometry = computed(move || cell_geometry(viewport, interval, index, size, chip_edges));
    let key = cell.event.key.clone();
    let event_selected =
        computed(move || row_selected.get() && store.focus().event.as_ref() == Some(&key));
    let color = computed(move || {
        let look = if event_selected.get() && matches!(store.pane(), Pane::Grid) {
            Look::Focused
        } else if row_selected.get() {
            Look::Lit
        } else {
            Look::Rest
        };
        let (g, window) = kit.with_theme(|t| (t.guide(), t.background.window));
        let (background, foreground, _) = look::colors(look, false, &g, window, None);
        let background = if postponed && look != Look::Focused {
            look::colors(look, true, &g, window, None).0
        } else {
            background
        };
        (background, foreground)
    });
    let name = super::display_title(store, &cell.event);
    let title = name.clone();
    let key = cell.event.key.clone();
    let lane = cell.lane;
    let game = stored(cell.event);
    let confirmed = computed({
        let key = key.clone();
        move || {
            !postponed
                && store
                    .channel_facts(&key, crate::stores::sports::ChoiceOrder::SNAPSHOT)
                    .first
                    .is_some()
        }
    });
    let status = move || {
        if postponed {
            Some(tr("Postponed"))
        } else {
            confirmed.get().then(|| tr("Confirmed by you"))
        }
    };
    let label = move || {
        let time = game.with(|event| {
            let facts =
                store.channel_facts(&event.key, crate::stores::sports::ChoiceOrder::SNAPSHOT);
            let time = facts.finished.unwrap_or_else(|| {
                hub_event_time(event, store.scores(Some(&event.key)), store.now())
            });
            if confirmed.get() {
                format!("{time} · {}", tr("Confirmed by you"))
            } else {
                sports_words::with_candidate_status(time, facts.candidates)
            }
        });
        format!("{name} · {}", time.replace('\n', ", "))
    };
    let event_for_menu = key.clone();
    let hover_row = row.clone();
    let hover_key = key.clone();
    let context_row = row.clone();
    let press = move || click(store, touch, &row, &key);
    let options = move || {
        touch.notify();
        if store.focus_event(Some(&context_row), &event_for_menu) {
            store.show_details(event_for_menu.clone(), false);
        }
    };
    let padding = move || size.of(CELL_PADDING).min(geometry.get().1 * 0.12);
    let available = move || (geometry.get().1 - 2.0 * padding()).max(0.0);
    let fitted = computed(move || {
        let measure = text_width(size, CELL_TITLE, CONDENSED, 400);
        let fits = |text: &str| text.lines().all(|line| measure(line) <= available());
        game.with(|event| {
            let snapshot = store.snapshot();
            let roles = snapshot
                .venue_roles
                .get(&event.key)
                .map_or(&[][..], |r| &r[..]);
            let matchup = event.matchup(roles);
            if matchup.display_pair().is_none() {
                return title.clone();
            }
            if store.scores(Some(&event.key)) == iptv_presentation::sports::Scores::Visible
                && !postponed
                && let Some([first, second]) = matchup.display_pair()
                && let Some((first, second)) = first.score.zip(second.score)
            {
                let prefix = format!("{first}–{second} · ");
                let label = fit_timeline_matchup(matchup, |text| fits(&format!("{prefix}{text}")));
                return format!("{prefix}{label}");
            }
            fit_timeline_matchup(matchup, fits)
        })
    });
    let paired = game.with(|event| event.participants.len() == 2);
    look::program_cell(size)
        .px(move || px(padding()))
        .h(move || px(height()))
        .test_id("sports-game")
        .z_index(move || i32::from(event_selected.get()))
        .role(AccessibilityRole::Cell)
        .label(label)
        .focusable(false)
        .accessibility_state(move || AccessibilityState {
            selected: event_selected.get(),
            ..Default::default()
        })
        .absolute()
        .left(move || px(geometry.get().0))
        .top(move || {
            let lane_height = row_lane_height.get();
            px(lane_height * lane as f32 + ((lane_height - height()) / 2.0).floor())
        })
        .w(move || px(geometry.get().1))
        .style_when(move || geometry.get().1 <= 0.0, |style| style.invisible())
        .accessibility_elements_hidden(move || geometry.get().1 <= 0.0)
        .bg(move || rgba(color.get().0))
        .on_mouse_enter(move |_: &MouseEvent| {
            if matches!(store.pane(), Pane::Grid) {
                store.focus_event(Some(&hover_row), &hover_key);
            }
        })
        .on_press(press)
        .on_long_press(options.clone())
        .accessibility_actions(move || {
            vec![nsh_core::AccessibilityActionDef {
                name: "longpress".into(),
                label: Some(
                    game.with(|event| sports_words::game_details(Some(&event.league)))
                        .into(),
                ),
            }]
        })
        .on_accessibility_action({
            let options = options.clone();
            move |action: &str| {
                if action == "longpress" {
                    options();
                }
            }
        })
        .on_context_menu(move |_: &nsh_core::ContextMenuEvent| options())
        .child(
            look::program_title(size, move || fitted.get())
                .test_id("sports-game-title")
                .number_of_lines(move || if confirmed.get() { 1_u32 } else { 2 })
                .text_size(move || {
                    if paired {
                        fitted.with(|text| {
                            text_size_to_fit(size, CELL_TITLE, CONDENSED, 400, text, available())
                        })
                    } else {
                        size.text_px(CELL_TITLE)
                    }
                })
                .text_color(move || rgba(color.get().1)),
        )
        .child(when(
            move || status().is_some(),
            move || {
                text(move || status().unwrap_or_default())
                    .test_id("sports-game-status")
                    .font_family(SANS)
                    .number_of_lines(1)
                    .text_size(move || {
                        text_size_to_fit(
                            size,
                            RULER,
                            SANS,
                            400,
                            status().unwrap_or_default(),
                            available(),
                        )
                    })
                    .text_color(move || rgba(color.get().1))
            },
        ))
}

fn click(store: SportsStore, touch: TouchHook, row: &RowKey, key: &EventKey) {
    touch.notify();
    if store.focus_event(Some(row), key) {
        store.key(iptv_nav::Action::Select);
    }
}

fn clear_chip_gutters(
    (left, width): (f32, f32),
    viewport: f32,
    inset: f32,
    minimum: f32,
    [before, after]: [bool; 2],
) -> (f32, f32) {
    if width <= 0.0 || (!before && !after) {
        return (left, width);
    }
    let start = if before { inset } else { 0.0 };
    let end = if after { viewport - inset } else { viewport };
    // Shift a sliver at either edge just far enough to keep it selectable.
    let minimum = width.min(minimum).min((end - start).max(0.0));
    let x = left.max(start).min((end - minimum).max(start));
    (x, ((left + width).min(end) - x).max(minimum))
}

fn cell_geometry(
    viewport: Viewport,
    interval: Option<Interval>,
    index: usize,
    size: Scale,
    chip_edges: [bool; 2],
) -> (f32, f32) {
    let width = viewport.width.get();
    let gap = size.of(look::CELL_GAP);
    let (left, seen) = match interval {
        Some(interval) => viewport.timed_cell(interval, width, gap),
        None => {
            let column = width / 3.0;
            let left = (index % 3) as f32 * column;
            clip_cell(left, left + column, width, gap)
        }
    };
    let touch = crate::kit::ui_kit::touch_surface();
    let bounds = if seen > 0.0 && touch {
        touch_cell(left, seen, width)
    } else {
        (left, seen)
    };
    let minimum = if touch {
        crate::kit::ui_kit::TOUCH
    } else {
        size.of(30.0)
    };
    clear_chip_gutters(bounds, width, chip_inset(size), minimum, chip_edges)
}

fn touch_cell(left: f32, seen: f32, viewport_width: f32) -> (f32, f32) {
    let target = seen.max(crate::kit::ui_kit::TOUCH).min(viewport_width);
    (left.min(viewport_width - target), target)
}

/// Intersect a game with its row viewport before applying spacing, so the
/// cell, text and touch target share the same bounds.
fn clip_cell(left: f32, right: f32, width: f32, gap: f32) -> (f32, f32) {
    let left = left.clamp(0.0, width);
    let right = right.clamp(0.0, width);
    let available = right - left - gap;
    if available > 0.0 {
        (left + gap / 2.0, available)
    } else {
        (left, 0.0)
    }
}

fn drag(body: View, viewport: Viewport, touch: TouchHook) -> View {
    let at = stored(0.0_f32);
    body.claim_touches(TouchClaim::on_pan(PanActivation::horizontal(
        px(DRAG_SLOP),
        px(DRAG_SLOP),
    )))
    .on_responder_grant(move |_: &ResponderEvent| {
        touch.notify();
        viewport.follow_now.replace(false);
        at.with(|at| *at = viewport.offset.get_untracked());
    })
    .on_responder_move(move |event: &ResponderEvent| {
        viewport.move_to(at.with(|at| *at) - event.gesture.delta.x.0);
    })
}

fn trackball(viewport: Viewport, touch: TouchHook, body: View) -> impl IntoElement {
    let width = signal(0.0_f32);
    let last = stored(WHEEL_PAD);
    let handle = element_ref();
    if !crate::host::DESKTOP {
        return body.into_element();
    }
    scroll()
        .horizontal()
        .scrollbar(false)
        .bounces(false)
        .flex_1()
        .content_offset(Point::new(px(WHEEL_PAD), px(0.0)))
        .element_ref(&handle)
        .on_layout(move |bounds: &Bounds<Points>| width.set(bounds.size.width.0))
        .on_scroll(move |event: &ScrollEvent| {
            let x = event.offset.x.0;
            let dx = x - last.with(|prior| std::mem::replace(prior, x));
            if dx != 0.0 && dx.abs() < WHEEL_PAD / 4.0 {
                touch.notify();
                viewport.follow_now.replace(false);
                viewport.move_to(viewport.offset.get_untracked() + dx);
            }
        })
        .on_scroll_end(move |_: &Point<Points>| {
            if last.with(|x| (*x - WHEEL_PAD).abs() > WHEEL_PAD / 2.0) {
                last.with(|x| *x = WHEEL_PAD);
                handle.scroll_to_offset(px(WHEEL_PAD), false);
            }
        })
        .child(
            view()
                .h_full()
                .w(move || px(width.get() + 2.0 * WHEEL_PAD))
                .child(
                    view()
                        .sticky()
                        .left(px(0.0))
                        .top(px(0.0))
                        .w(move || px(width.get()))
                        .h_full()
                        .child(body),
                ),
        )
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::{
        TICK_STEP, Tick, badge_width, clip_cell, lane_for, ruler_labels, tick_step, touch_cell,
    };

    #[test]
    fn measured_ruler_labels_skip_partial_edges_and_leave_room_for_dates() {
        assert_eq!(tick_step(61.0, 60.0 / TICK_STEP as f32), 2 * TICK_STEP);
        assert_eq!(tick_step(60.0, 62.0 / TICK_STEP as f32), TICK_STEP);
        let ticks = [-4.0, 4.0, 26.0, 68.0, 90.0].map(|x| Tick {
            instant: x as i64,
            x,
            date: x == 26.0,
        });
        let measure = |_: &str| 27.0;
        let times = ruler_labels(ticks.iter(), 100.0, 4.0, measure, |at| at.to_string());
        let dates = ruler_labels(
            ticks.iter().filter(|tick| tick.date),
            100.0,
            4.0,
            measure,
            |_| "Tue 15 Dec".into(),
        );
        assert_eq!(
            times
                .iter()
                .map(|tick| tick.text.as_str())
                .collect::<Vec<_>>(),
            ["4", "68"]
        );
        assert_eq!(dates[0].text, "Tue 15 Dec");
    }

    #[test]
    fn four_letter_badge_keeps_the_complete_measured_code_at_large_type() {
        assert_eq!(badge_width(44.0, 41.0, 4.0), 50.0);
        assert_eq!(badge_width(44.0, 29.0, 4.0), 44.0);
    }

    #[test]
    fn visible_game_boxes_clear_chips_at_both_edges() {
        assert_eq!(
            super::clear_chip_gutters((2.0, 30.0), 300.0, 40.0, 30.0, [true, false]),
            (40.0, 30.0)
        );
        assert_eq!(
            super::clear_chip_gutters((252.0, 48.0), 300.0, 56.0, 48.0, [true, true]),
            (196.0, 48.0)
        );
        assert_eq!(
            super::clear_chip_gutters((2.0, 296.0), 300.0, 40.0, 30.0, [true, true]),
            (40.0, 220.0)
        );
        assert_eq!(
            super::clear_chip_gutters((80.0, 80.0), 300.0, 40.0, 30.0, [true, false]),
            (80.0, 80.0)
        );
    }

    #[test]
    fn viewport_midpoint_inside_a_gap_resumes_at_the_next_game() {
        use super::*;
        use iptv_core::sports::{EventStatus, LeagueKey};
        use nsh_core::element::{Runtime, create_root};

        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = create_root(|| {
            let hour = 3_600;
            let window = Interval::new(0, 8 * hour).unwrap();
            let fixture = |key: &str, start| Event {
                key: EventKey(key.into()),
                league: LeagueKey("generated-league".into()),
                participants: Vec::new(),
                interval: Interval::new(start, start + hour),
                status: EventStatus::Scheduled,
                scores: None,
            };
            let events = [
                fixture("generated-early", hour),
                fixture("generated-late", 5 * hour),
            ];
            let projection =
                computed(move || Timeline::new(window, 0, Coverage::ListedGames, &events));
            let viewport = Viewport {
                projection,
                width: signal(VIEW_SECONDS),
                offset: signal(60.0),
                grid_width: signal(0.0),
                team_width: computed(|| px(0.0)),
                follow_now: nsh_core::prelude::stored(false),
            };
            let midpoint = viewport.width.get() / 2.0;
            assert_eq!(
                projection.with(|p| p.instant((midpoint + 60.0) as i64)),
                None
            );
            assert_eq!(viewport.instant_at(midpoint), 5 * hour);
        });
        owner.dispose();
    }

    #[test]
    fn sports_cells_fit_the_viewport_across_both_edges() {
        assert_eq!(clip_cell(-50.0, 45.0, 100.0, 3.0), (1.5, 42.0));
        assert_eq!(clip_cell(60.0, 200.0, 100.0, 3.0), (61.5, 37.0));
        assert_eq!(clip_cell(-50.0, 200.0, 100.0, 3.0), (1.5, 97.0));
        assert_eq!(clip_cell(-50.0, -5.0, 100.0, 3.0), (0.0, 0.0));
        assert_eq!(clip_cell(110.0, 150.0, 100.0, 3.0), (100.0, 0.0));
        assert_eq!(clip_cell(99.0, 120.0, 100.0, 3.0), (99.0, 0.0));
    }

    #[test]
    fn clipped_touch_targets_fit_the_viewport_and_do_not_share_space() {
        let mut ends = Vec::new();
        for (clip, expected) in [
            ((1.5, 42.0), (1.5, 48.0, 0)),
            ((39.5, 10.0), (39.5, 48.0, 1)),
            ((61.5, 37.0), (52.0, 48.0, 0)),
        ] {
            let (left, width) = touch_cell(clip.0, clip.1, 100.0);
            let lane = lane_for(&mut ends, left, left + width);
            assert_eq!((left, width, lane), expected);
        }
    }
}
