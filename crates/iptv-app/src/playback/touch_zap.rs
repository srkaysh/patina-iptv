//! Changing channel by touch over full-screen live video (#285): a
//! vertical swipe on the video, the play bar's channel buttons and the
//! video's accessibility actions.

use iptv_presentation::touch_zap::{Outcome, Swipe};
use nsh_core::prelude::*;

use crate::kit::facts::Kit;
use crate::kit::fonts::OSD_TEXT;
use crate::stores::panels::PanelsStore;
use crate::theme::RADIUS_LARGE;
use crate::tint;

const WHITE: u32 = 0xFFFFFF;
const PANEL_ALPHA: u8 = 0xE0;
/// The preview banner's height, about: it is centered on the finger.
const PREVIEW_HEIGHT: f32 = 76.0;

/// Swiping over video needs a touch-capable layout. Outside a running
/// app, where no device is known, offer the setting.
pub(crate) fn swipe_offered() -> bool {
    try_os().is_none()
        || !matches!(
            idiom(),
            nsh_core::platform::Idiom::Tv | nsh_core::platform::Idiom::Terminal
        )
}

/// Shared by the video and its UI ancestor, so a second finger on a
/// sibling control cancels the video's gesture too.
#[derive(Clone, Copy)]
pub(crate) struct Gesture {
    swipe: Stored<Swipe>,
    pub swiped: Stored<bool>,
}

impl Gesture {
    pub(crate) fn new() -> Self {
        Self {
            swipe: stored(Swipe::default()),
            swiped: stored(false),
        }
    }

    /// Observe starts anywhere in the UI without admitting a new swipe.
    /// Keep the original pointer ignored until it lifts: resetting here
    /// could let the second finger start a new gesture on the video.
    pub(crate) fn observe(self, store: PanelsStore, event: &nsh_core::TouchEvent) {
        let apply = store.hooks().touch_zap_apply.clone();
        for point in event
            .points
            .iter()
            .filter(|point| point.changed && point.pointer_type == nsh_core::PointerType::Touch)
        {
            if event.phase != nsh_core::TouchPhase::Start {
                if matches!(
                    event.phase,
                    nsh_core::TouchPhase::End | nsh_core::TouchPhase::Cancel
                ) {
                    let outcome = self.swipe.with(|swipe| swipe.cancel(point.id));
                    apply(outcome, point.page.y.0);
                }
                continue;
            }
            let outcome = self.swipe.with(|swipe| {
                if swipe.pointer().is_some_and(|id| id != point.id) {
                    let size = crate::kit::viewport::size();
                    swipe.down(
                        point.id,
                        (point.page.x.0, point.page.y.0),
                        event.timestamp,
                        (size.width.0, size.height.0),
                    )
                } else {
                    Outcome::None
                }
            });
            if outcome != Outcome::None {
                self.swiped.with(|swiped| *swiped = true);
            }
            apply(outcome, point.page.y.0);
        }
    }
}

/// The touches on `video` (the full-screen tap catcher): the first
/// finger's swipe.
pub(crate) fn watch<E: Interactive>(video: E, store: PanelsStore, gesture: Gesture) -> E {
    let Gesture { swipe, swiped, .. } = gesture;
    let hooks = store.hooks();
    let takes_swipes_fx = hooks.takes_swipes.clone();
    // An overlay can take touch delivery before the video sees End/Cancel.
    // Clear the gesture as soon as video stops admitting it.
    effect(move || {
        if !takes_swipes_fx() {
            untracked(|| {
                swipe.with(Swipe::reset);
                store.clear_swipe();
            });
        }
    });
    // Made again mid-swipe (live video turned into a replay): its banner
    // goes with it.
    cleanup(move || {
        swipe.with(Swipe::reset);
        swiped.with(|swiped| *swiped = false);
        store.clear_swipe();
    });
    let takes_swipes = hooks.takes_swipes.clone();
    let apply = hooks.touch_zap_apply.clone();
    video.on_touch(move |e: &nsh_core::TouchEvent| {
        for p in e.points.iter().filter(|p| p.changed) {
            let (id, at, t) = (p.id, (p.page.x.0, p.page.y.0), e.timestamp);
            let outcome = match e.phase {
                nsh_core::TouchPhase::Start => {
                    let finger = p.pointer_type == nsh_core::PointerType::Touch;
                    let alone = e.points.iter().all(|point| {
                        point.pointer_type != nsh_core::PointerType::Touch || point.id == id
                    });
                    let admitted = finger && alone && untracked(|| takes_swipes());
                    if admitted {
                        apply(swipe.with(Swipe::reset), at.1);
                    }
                    swipe.with(|s| {
                        if !s.swiping() {
                            swiped.with(|w| *w = false);
                        }
                        if admitted || s.swiping() {
                            let size = crate::kit::viewport::size();
                            s.down(id, at, t, (size.width.0, size.height.0))
                        } else {
                            s.reset()
                        }
                    })
                }
                nsh_core::TouchPhase::Move | nsh_core::TouchPhase::End
                    if !untracked(|| takes_swipes()) =>
                {
                    swipe.with(Swipe::reset)
                }
                nsh_core::TouchPhase::Move => swipe.with(|s| s.moved(id, at, t)),
                nsh_core::TouchPhase::End => swipe.with(|s| s.up(id, at, t)),
                nsh_core::TouchPhase::Cancel => swipe.with(|s| s.cancel(id)),
            };
            if outcome != Outcome::None {
                swiped.with(|w| *w = true);
            }
            apply(outcome, at.1);
        }
    })
}

/// The accessibility actions of the full-screen video: next and previous
/// channel, for a screen reader, which takes swipes for itself.
pub(crate) fn actions() -> Vec<nsh_core::AccessibilityActionDef> {
    let mut actions = vec![
        nsh_core::AccessibilityActionDef {
            name: "next_channel".into(),
            label: Some(crate::kit::i18n::tr("Next channel").into()),
        },
        nsh_core::AccessibilityActionDef {
            name: "previous_channel".into(),
            label: Some(crate::kit::i18n::tr("Previous channel").into()),
        },
    ];
    if crate::IOS {
        for name in ["increment", "decrement"] {
            actions.push(nsh_core::AccessibilityActionDef {
                name: name.into(),
                label: None,
            });
        }
    }
    actions
}

/// The banner a swipe drags over the video, centered on the finger: the
/// channel's number and name and its program on air. Faint until the
/// swipe has gone far enough to change channel.
pub(crate) fn layer(store: PanelsStore, kit: Kit) -> impl IntoElement {
    let hooks = store.hooks();
    let takes_swipes = hooks.takes_swipes.clone();
    let preview = computed(move || store.swipe_preview().filter(|_| takes_swipes()));
    let channel_number = hooks.channel_number.clone();
    let channel_name = hooks.channel_name.clone();
    let score_privacy = hooks.score_privacy.clone();
    let guide_data = hooks.guide_data.clone();
    let catalog = hooks.catalog.clone();
    let focus_now = hooks.focus_now.clone();
    when(
        move || preview.with(Option::is_some),
        move || {
            let channel = move || preview.get().map_or(0, |p| p.channel);
            let channel_number = channel_number.clone();
            let channel_name = channel_name.clone();
            let channel_privacy = score_privacy.clone();
            let listing_privacy = score_privacy.clone();
            let guide_data = guide_data.clone();
            let catalog = catalog.clone();
            let focus_now = focus_now.clone();
            let top = move || {
                let y = preview.get().map_or(0.0, |p| p.y);
                let (high, low) = (
                    safe_area().top.0 + 8.0,
                    crate::kit::viewport::size().height.0
                        - safe_area().bottom.0
                        - PREVIEW_HEIGHT
                        - 8.0,
                );
                px((y - PREVIEW_HEIGHT / 2.0).clamp(high, low.max(high)))
            };
            view()
                .test_id("swipe-preview")
                .absolute()
                .left(px(0.0))
                .right(px(0.0))
                .top(top)
                .items_center()
                .pointer_events(PointerEvents::None)
                .accessibility_elements_hidden(|| true)
                .child(
                    view()
                        .max_w(px(560.0))
                        .mx(px(24.0))
                        .gap(px(4.0))
                        .px(px(20.0))
                        .py(px(12.0))
                        .rounded(px(RADIUS_LARGE))
                        .bg(move || kit.with_theme(|t| tint(t.background.panel, PANEL_ALPHA)))
                        .opacity(move || {
                            if preview.get().is_some_and(|p| p.committing) {
                                1.0_f32
                            } else {
                                0.7
                            }
                        })
                        .child(
                            text(move || {
                                let channel = channel();
                                crate::kit::listing_labels::channel_label(
                                    &channel_name(channel),
                                    channel_number(channel),
                                    channel_privacy(),
                                )
                            })
                            .test_id("swipe-preview-channel")
                            .number_of_lines(1)
                            .text_size(px(OSD_TEXT))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(WHITE)),
                        )
                        .child(
                            text(move || {
                                guide_data();
                                let channel = channel();
                                let catalog = catalog();
                                let now = focus_now();
                                crate::kit::listing_labels::listing_with_privacy(
                                    catalog.listing(channel, catalog.program_at(channel, now)),
                                    false,
                                    listing_privacy(),
                                )
                            })
                            .number_of_lines(1)
                            .text_size(px(OSD_TEXT))
                            .text_color(rgb(WHITE)),
                        ),
                )
        },
    )
}
