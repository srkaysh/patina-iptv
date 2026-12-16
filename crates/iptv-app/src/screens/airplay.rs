//! Pure native-view hosts for Apple's AirPlay button overlay and route picker.
//!
//! Renders [`CastStore`] state and dispatches [`AirPlayEvent`]s; no `Ui`, no
//! `WindowSet`, and no direct runtime/settings access.

use iptv_presentation::cast::CastButton;
use nsh_core::prelude::*;
use serde_json::json;

use crate::kit::facts::TouchHook;
use crate::kit::i18n::tr;
use crate::stores::cast::{AirPlayEvent, CastStore};

/// Apple's button over Patina's AirPlay icon: invisible, but it takes the
/// click or tap (its glyph is cleared; it is neither hidden nor transparent, which
/// would stop AppKit's and UIKit's hit tests from reaching it). It is the one
/// AirPlay element VoiceOver reaches: this host is no element of its own (its
/// label and states stay for the headless scenarios), and Patina's control
/// under it is none either (`play_bar::button`). A key or the remote on
/// Patina's control opens Apple's menu through `open`.
pub(crate) fn overlay(store: CastStore, size: f32) -> View {
    // Apple's menu cannot outlive the button that opened it, which then
    // never reports it closed: forget it, or the play bar stays held open.
    cleanup(move || {
        store.airplay_event(AirPlayEvent::OverlayDisposed);
    });
    view().absolute().inset_0().child(
        native("tv.cast-picker")
            .test_id("play-bar-airplay-picker")
            .w(px(size))
            .h(px(size))
            .accessibility_state(move || AccessibilityState {
                busy: store.is_busy(),
                has_popup: true,
                expanded: Some(store.destination(CastButton::AirPlay).open),
                selected: store.destination(CastButton::AirPlay).active,
                ..Default::default()
            })
            .label(move || tr("AirPlay"))
            .accessible(false)
            .prop("owner", move || json!(store.native_cast_view()))
            .prop("glyph", move || json!("hidden"))
            .prop("open", move || json!(store.airplay_menu_serial())),
    )
}

pub(crate) fn picker(
    store: CastStore,
    is_main_non_pip: bool,
    play_bar_shows: impl Fn() -> bool + Copy + 'static,
    touch: TouchHook,
) -> View {
    if !is_main_non_pip || store.native_cast_view().is_none() {
        return view();
    }
    // Return the serial as soon as this handoff settles (or immediately if
    // rejected). Native cleanup only touches that choice's priming item.
    let choice_reply = signal(None::<(u64, bool)>);
    view()
        // This host is always mounted, including while the play bar disappears.
        .w(px(0.0))
        .h(px(0.0))
        .accessibility_elements_hidden(true)
        .pointer_events(PointerEvents::None)
        .child(
            native("tv.airplay")
                .test_id("airplay-host")
                .w(px(0.0))
                .h(px(0.0))
                .prop("owner", move || json!(store.native_cast_view()))
                // Apple's detector costs power: it runs only while casting
                // is possible here and the play bar or Apple's menu shows.
                // Its last report stands meanwhile (`offered`).
                .prop("detectRoutes", move || {
                    json!(store.available() && (play_bar_shows() || store.picker_open()))
                })
                .prop("finishedChoice", move || {
                    json!(choice_reply.get().and_then(|(serial, started)| {
                        (!started || !store.is_busy()).then_some(serial)
                    }))
                })
                .on_native_event(move |event: &NativeEvent| match event.name.as_ref() {
                    "routes-detected" => {
                        let detected = event.data.as_bool().unwrap_or(false);
                        store.airplay_event(AirPlayEvent::RoutesDetected(detected));
                    }
                    "routes-open" => {
                        store.airplay_event(AirPlayEvent::RoutesOpen);
                        touch.notify();
                    }
                    "routes-closed" => {
                        store.airplay_event(AirPlayEvent::RoutesClosed);
                    }
                    "route-selected" => {
                        let started = store
                            .airplay_event(AirPlayEvent::RouteSelected)
                            .unwrap_or(false);
                        choice_reply.set(event.data.as_u64().map(|serial| (serial, started)));
                    }
                    "local-selected" => {
                        store.airplay_event(AirPlayEvent::LocalSelected);
                    }
                    _ => {}
                }),
        )
}
