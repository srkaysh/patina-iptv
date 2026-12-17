//! The wizard's text field session. The shared sheet renders its input.

use std::rc::Rc;

use iptv_presentation::wizard::Shown;
use nsh_core::prelude::*;

use crate::kit::facts::{Kit, TouchHook};
use crate::kit::ui_kit::entry::{KitSheet, panel_kit};
use crate::kit::wizard_words as words;
use crate::stores::wizard::WizardStore;

/// The sheet; made when entry starts, so its input exists only then.
pub(crate) fn sheet(store: WizardStore, kit: Kit, touch: TouchHook) -> impl IntoElement {
    let Some(field) = store.editing_field() else {
        return view();
    };
    let keyboard = if field.is_url() {
        KeyboardType::Url
    } else {
        KeyboardType::Default
    };
    panel_kit(
        kit,
        touch,
        KitSheet {
            label: words::label(field).to_owned(),
            placeholder: words::wizard_placeholder(store.kind(), field),
            keyboard,
            masked: field.is_masked(Shown::Typing),
            current: Rc::new(move || store.editing_text()),
            note: Rc::new(String::new),
            set: Rc::new(move |t: &str| store.set_editing_text(t)),
            done: Rc::new(move || store.commit_editing()),
            cancel: Rc::new(move || store.cancel_editing()),
        },
    )
}
