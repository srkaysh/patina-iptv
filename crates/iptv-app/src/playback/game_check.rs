//! The "Is this…?" card over a game on a channel nobody verified.
//! Not sure yet is focused when it opens, so a stray OK saves nothing.

use iptv_core::sports::leagues::GameNoun;
use nsh_core::prelude::*;

use crate::kit::facts::{Kit, TouchHook};
use crate::kit::i18n::{tr, trf};
use crate::kit::scale::{Scale, tv_hint_size};
use crate::kit::ui_kit;
use crate::root::sports_watch::{Answer, Question, answer, answer_button, details_event, question};
use crate::theme::LIST_TEXT;

const MARGIN: f32 = 24.0;
const CARD_WIDTH: f32 = 660.0;

/// The card switches all three answers to rows together when space is tight.
pub(crate) fn stacked(scale: f32) -> bool {
    crate::kit::layout::sports_agenda()
        || available_width(scale) < CARD_WIDTH * scale * crate::wiring::settings::text_factor()
}

fn available_width(scale: f32) -> f32 {
    let safe = safe_area();
    (crate::kit::viewport::size().width.0 - safe.left.0 - safe.right.0 - 2.0 * MARGIN * scale)
        .max(0.0)
}

pub(crate) fn layer(ui: Owner, kit: Kit, touch: TouchHook) -> impl IntoElement {
    let question = computed(move || question(ui));
    let noun = computed(move || {
        question
            .with(|question| {
                question.as_ref().and_then(|_| {
                    let event = details_event(ui)?;
                    let event = crate::root::sports::store(ui)?.event(&event)?;
                    Some(GameNoun::for_league(&event.league.0))
                })
            })
            .unwrap_or_default()
    });
    let size = Scale::new();
    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::BoxNone)
        .child(when(
            move || question.with(Option::is_some),
            move || card(ui, question, noun, kit, touch, size),
        ))
}

fn card(
    ui: Owner,
    question: Memo<Option<Question>>,
    noun: Memo<GameNoun>,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
) -> View {
    let field = move |read: fn(&Question) -> String| {
        move || question.with(|q| q.as_ref().map(read).unwrap_or_default())
    };
    let stacked = move || stacked(size.get());
    let button = move |which: Answer| {
        ui_kit::button_kit(
            kit,
            touch,
            size,
            move || {
                question.with(|q| {
                    q.as_ref()
                        .map_or_else(|| answer_button(which, None), |q| q.button(which))
                })
            },
            move || question.with(|q| q.as_ref().map(|q| q.focus)) == Some(which),
            move || answer(ui, which),
        )
        .flex_shrink(1.0)
    };
    ui_kit::dialog_card_kit(kit, size, CARD_WIDTH)
        .w(move || px(size.text_scaled(CARD_WIDTH)))
        .max_w(move || px(available_width(size.get())))
        .test_id("game-check")
        .role(AccessibilityRole::Dialog)
        .label(move || {
            trf(
                "Is this {game}?",
                &[("game", (&field(|q| q.title.clone())()).into())],
            )
        })
        .absolute()
        .right(move || px(safe_area().right.0 + size.of(MARGIN)))
        .bottom(move || px(safe_area().bottom.0 + size.of(MARGIN)))
        .pointer_events(PointerEvents::Auto)
        .child(
            ui_kit::caption(size, move || {
                format!(
                    "{} · {}",
                    field(|q| q.channel.clone())(),
                    tr("Not verified")
                )
            })
            .text_size(move || tv_hint_size(size.text_px(16.0))),
        )
        .child(ui_kit::question(size, move || {
            trf(
                "Is this {game}?",
                &[("game", (&field(|q| q.title.clone())()).into())],
            )
        }))
        .child(
            ui_kit::body(size, move || {
                question.with(|q| {
                    q.as_ref()
                        .map(|q| question_reason(q, noun.get()))
                        .unwrap_or_default()
                })
            })
            .test_id("game-check-explanation")
            .text_size(move || tv_hint_size(size.text_px(18.0)))
            .text_color(rgb(LIST_TEXT)),
        )
        .child(when(
            move || question.with(|q| q.as_ref().is_some_and(|q| q.listing.is_some())),
            move || {
                ui_kit::caption(size, field(|q| q.listing.clone().unwrap_or_default()))
                    .test_id("game-check-listing")
                    .text_size(move || tv_hint_size(size.text_px(16.0)))
            },
        ))
        .child(
            ui_kit::body(size, move || {
                save_answer(noun.get(), crate::kit::scale::tv())
            })
            .text_size(move || tv_hint_size(size.text_px(18.0)))
            .text_color(rgb(LIST_TEXT)),
        )
        .child(dynamic(move || {
            let buttons = if stacked() {
                view().flex_col()
            } else {
                view().flex_row()
            };
            buttons
                .test_id("game-check-buttons")
                .mt(move || size.px(8.0))
                .gap(move || size.px(10.0))
                .child(button(Answer::Later).test_id("game-check-later"))
                .child(button(Answer::Yes).test_id("game-check-yes"))
                .child(button(Answer::No).test_id("game-check-no"))
        }))
}

fn question_reason(question: &Question, noun: GameNoun) -> String {
    if let Some(at) = question.early_start {
        let time = crate::kit::clock::time_only(at);
        let early = trf(
            match noun {
                GameNoun::Game => "The guide lists this game from {time}, before kickoff.",
                GameNoun::Match
                    if question.league.as_ref().is_some_and(|league| {
                        crate::kit::sports_words::StartWording::for_league(league)
                            == crate::kit::sports_words::StartWording::MatchKickoff
                    }) =>
                {
                    "The guide lists this match from {time}, before kick-off."
                }
                GameNoun::Match => "The guide lists this match from {time}, before kickoff.",
            },
            &[("time", time.as_str().into())],
        );
        if question.overlaps
            && let Some(explanation) = &question.explanation
        {
            return format!("{explanation}\n{early}");
        }
        return early;
    }
    question.explanation.clone().unwrap_or_else(|| {
        tr(match (noun, question.guide_candidate) {
            (GameNoun::Game, true) => "The guide does not verify this game.",
            (GameNoun::Game, false) => "This channel's guide doesn't name the game.",
            (GameNoun::Match, true) => "The guide does not verify this match.",
            (GameNoun::Match, false) => "This channel's guide doesn't name the match.",
        })
        .to_owned()
    })
}

fn save_answer(noun: GameNoun, tv: bool) -> &'static str {
    tr(match (noun, tv) {
        (GameNoun::Game, true) => {
            "Yes saves this channel for this game on this TV. You can undo it."
        }
        (GameNoun::Game, false) => {
            "Yes saves this channel for this game on this device. You can undo it."
        }
        (GameNoun::Match, true) => {
            "Yes saves this channel for this match on this TV. You can undo it."
        }
        (GameNoun::Match, false) => {
            "Yes saves this channel for this match on this device. You can undo it."
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kit::i18n::in_language;

    #[test]
    fn the_question_uses_match_copy_and_preserves_the_generic_copy() {
        let question = Question {
            league: None,
            title: "Generated Bayview – Red Valley".into(),
            channel: "Local B".into(),
            listing: None,
            explanation: None,
            overlaps: false,
            early_start: None,
            guide_candidate: true,
            next: None,
            focus: Answer::Later,
        };
        for (locale, noun, reason, answer) in [
            (
                "en",
                GameNoun::Match,
                "The guide does not verify this match.",
                "Yes saves this channel for this match on this device. You can undo it.",
            ),
            (
                "en",
                GameNoun::Game,
                "The guide does not verify this game.",
                "Yes saves this channel for this game on this device. You can undo it.",
            ),
            (
                "fr",
                GameNoun::Match,
                "Le guide ne confirme pas ce match.",
                "Si vous choisissez Oui, cette chaîne sera enregistrée pour ce match sur cet appareil. Vous pouvez annuler ce choix.",
            ),
            (
                "fr",
                GameNoun::Game,
                "Le guide ne confirme pas ce match.",
                "Si vous choisissez Oui, cette chaîne sera enregistrée pour ce match sur cet appareil. Vous pouvez annuler ce choix.",
            ),
        ] {
            in_language(locale, || {
                assert_eq!(
                    question_reason(&question, noun),
                    reason,
                    "{locale}/{noun:?}"
                );
                assert_eq!(save_answer(noun, false), answer, "{locale}/{noun:?}");
            });
        }
    }
}
