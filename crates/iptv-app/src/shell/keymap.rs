//! Live, validated remote keymap and override lookups.

use iptv_nav::remap;
use iptv_nav::{Binding, Context, Keymap, Press, RemoteKey};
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

pub(crate) fn keymap_for(bindings: &[KeyBinding], record_offered: bool) -> Keymap {
    Keymap::with_user_bindings(
        crate::shell::input::PROFILE,
        strip_offered(),
        record_offered,
        bindings.iter().filter_map(validated),
    )
}

pub fn keymap() -> Keymap {
    let record_offered = untracked(crate::wiring::capabilities::record_now).offered();
    keymap_for(&saved(), record_offered)
}

pub fn overridden(context: Context, key: RemoteKey) -> bool {
    remap::has_context_override(
        saved().iter().filter_map(validated),
        strip_offered(),
        context,
        key,
    )
}

/// Preserve an explicit toggle for the resolved press without changing dedicated media
/// key semantics merely because a long press has been remapped.
pub(crate) fn media_toggle_override(context: Context, key: RemoteKey, press: Press) -> bool {
    remap::has_play_pause_override(saved().iter().filter_map(validated), context, key, press)
}

#[cfg(test)]
mod tests {
    use super::*;
    use iptv_nav::Action;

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
