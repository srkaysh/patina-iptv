//! Live, validated remote keymap and override lookups.

use iptv_nav::remap;
use iptv_nav::{Action, Binding, Context, Keymap, Press, RemoteKey};
use iptv_settings::{KeyBinding, PressKind, Target, keys};
use nsh_core::prelude::*;

use crate::wiring::settings;

pub(crate) fn saved() -> Vec<KeyBinding> {
    settings::get()
        .key_bindings(keys::KEY_OVERRIDES, &Target::Global)
        .to_vec()
}

pub(crate) fn validated(b: &KeyBinding) -> Option<Binding> {
    remap::checked_binding(
        b.context.as_deref()?,
        &b.key,
        b.press == PressKind::Long,
        &b.action,
    )
}

/// The recently watched strip opens on a TV alone (`Keymap::tv`).
pub(crate) fn strip_offered() -> bool {
    idiom() == nsh_core::platform::Idiom::Tv
}

/// The saved bindings that act here. A key bound to the recently watched
/// strip on a TV keeps its own meaning elsewhere, where the strip never
/// opens.
fn effective(bindings: &[KeyBinding]) -> impl Iterator<Item = Binding> + '_ {
    let strip = strip_offered();
    bindings
        .iter()
        .filter_map(validated)
        .filter(move |b| strip || b.action != Action::ShowRecent)
}

pub(crate) fn keymap_for(bindings: &[KeyBinding], record_offered: bool) -> Keymap {
    let mut map = if strip_offered() {
        Keymap::tv()
    } else {
        Keymap::for_profile(crate::shell::input::PROFILE)
    };
    for b in effective(bindings) {
        map.set_override(b);
    }
    // Where Record now is not offered, nothing is bound to it by default
    // and a binding saved elsewhere does nothing (`recordings_view::current`).
    if !record_offered {
        map.unbind_defaults(Action::Record);
    }
    map
}

pub fn keymap() -> Keymap {
    let record_offered = untracked(crate::wiring::capabilities::record_now).offered();
    keymap_for(&saved(), record_offered)
}

pub fn overridden(context: Context, key: RemoteKey) -> bool {
    effective(&saved()).any(|b| b.context == Some(context) && b.key == key)
}

/// Preserve an explicit toggle for the resolved press without changing dedicated media
/// key semantics merely because a long press has been remapped.
pub(crate) fn media_toggle_override(context: Context, key: RemoteKey, press: Press) -> bool {
    saved().iter().filter_map(validated).any(|b| {
        b.key == key
            && b.press == press
            && b.action == Action::PlayPause
            && (b.context.is_none() || b.context == Some(context))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_persisted_binding_cannot_instate_record() {
        let binding = KeyBinding::new(Some("player"), "red", PressKind::Short, "record");
        assert!(validated(&binding).is_none());
    }

    #[test]
    fn persisted_overrides_cannot_take_editor_input_or_short_back() {
        assert!(validated(&KeyBinding::new(None, "red", PressKind::Short, "stop")).is_none());
        assert!(
            validated(&KeyBinding::new(
                Some("editor"),
                "ok",
                PressKind::Short,
                "stop"
            ))
            .is_none()
        );
        assert!(
            validated(&KeyBinding::new(
                Some("guide"),
                "back",
                PressKind::Short,
                "ignore"
            ))
            .is_none()
        );
        let binding = KeyBinding::new(Some("player"), "green", PressKind::Long, "show_controls");
        let parsed = validated(&binding).unwrap();
        assert_eq!(
            (parsed.context, parsed.key, parsed.press, parsed.action),
            (
                Some(Context::Player),
                RemoteKey::Green,
                Press::Long,
                Action::ShowControls
            )
        );
    }
}
