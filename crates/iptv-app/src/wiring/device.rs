//! The device signals features are gated by, as the host reports them now
//! (`iptv_presentation::capabilities::Device`):
//!
//! - The form factor (phone, tablet, TV, desktop). A desktop build is a
//!   desktop and a browser TV package (Tizen) a TV, from the build. An
//!   iPad build follows the system's idiom, which is the device's, not
//!   the window's. Android's activity reports it ([`bridge`]): a TV by its
//!   UI mode or the leanback feature, otherwise a phone or a tablet by
//!   the physical display's smallest width, so a tablet's split-screen
//!   window stays a tablet. NSH's idiom cannot stand in for it there: it
//!   follows the window's smallest width.
//! - The window size class (`crate::kit::layout::Class`), of the current
//!   window at the guide's scale and the viewer's text size.
//! - The connected input: a hardware keyboard or a D-pad. A desktop has a
//!   keyboard and a browser TV its remote, from the build; Android's
//!   activity reports `Configuration.keyboard` and `navigation`, again on
//!   each configuration change. iPadOS reports `GCKeyboard` on mount and
//!   whenever its connect or disconnect notifications arrive.
//! - The video decoders the device runs at once, where its host measures
//!   them: Android's activity reports its hardware H.264 decoder's
//!   instance limit (`MediaCodecInfo.CodecCapabilities`), which can only
//!   lower the platform's budget (`Host::decoder_slots`).
//!
//! Every value is reactive: a closure that reads one runs again when it
//! changes, so gates follow a foldable opening, a resized window or a
//! keyboard attached during a session without a rebuild.
//!
//! Beside them, what the system's accessibility settings ask of panels
//! that hide by themselves ([`recommended`], [`assistive`]): Android's
//! recommended timeouts and whether Switch Access runs, which the same
//! observer reports, and whether a screen reader runs, which NSH reports
//! on every host.
//!
//! And the display the window is on ([`display`]): its modes, identity,
//! connection and the system's frame-rate preference (Android's `display`
//! event), with the host's answers to the app's display-mode requests
//! ([`mode_report`]) and the request itself ([`request_display_mode`],
//! the observer's `displayMode` prop). Its events and props are the typed
//! device contract (`iptv_player_mpv::DeviceEvent`); the older reports are
//! read field by field here.

use std::cell::Cell;

use iptv_core::capabilities::{FormFactor, Host, Input, Platform};
use iptv_player_mpv::{
    DEVICE_VIEW, DeviceEvent, DeviceEventError, DeviceProp, Display, DisplayModeProps, ModeReport,
};
use iptv_presentation::capabilities::Device;
use nsh_core::platform::Idiom;
use nsh_core::prelude::*;

use crate::kit::layout::Class;

/// What the host reported: nothing until it does.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Report {
    form_factor: Option<FormFactor>,
    input: Option<Input>,
    decoders: Option<usize>,
    /// `None` until Android explicitly identifies its distribution channel.
    pub(crate) direct_apk: Option<bool>,
    pub(crate) direct_android_build: Option<(u64, u64)>,
}

/// How long the system asks panels that hide by themselves to stay, at
/// least, for this viewer (ms; 0 where it asks nothing): Android's
/// `AccessibilityManager.getRecommendedTimeoutMillis`, set in its
/// accessibility settings as the time to take action.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Recommended {
    /// For panels with controls (`FLAG_CONTENT_CONTROLS`).
    pub controls_ms: u64,
    /// For panels to read (`FLAG_CONTENT_TEXT`).
    pub text_ms: u64,
}

/// The system's accessibility settings, as the host reported them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Accessibility {
    recommended: Recommended,
    /// Switch Access (or another switch service) runs: its user steps
    /// through the controls by switch, as slowly as they need.
    switch_access: bool,
}

/// The display facts and the display-mode exchange: kept apart from
/// [`Report`], which is `Copy` and read by every gate.
#[derive(Clone, Copy)]
struct Displays {
    /// The latest `display` event; `None` until the host sends one (only
    /// Android does).
    facts: Signal<Option<Display>>,
    /// The latest `displayMode` event.
    report: Signal<Option<ModeReport>>,
    /// What the app asks the host for: the `displayMode` prop.
    request: Signal<DisplayModeProps>,
    /// What the app asks the host for: the `landscape` prop.
    landscape: Signal<bool>,
}

type Reported = (Signal<Report>, Displays, Signal<Option<String>>);

thread_local! {
    /// The observer's reports: the device report, the display's, and the name
    /// the device's user gave it.
    static REPORTED: Cell<Option<Reported>> = const { Cell::new(None) };
    static ACCESSIBILITY: Cell<Option<Signal<Accessibility>>> = const { Cell::new(None) };
}

fn displays() -> Option<Displays> {
    Some(REPORTED.with(Cell::get)?.1)
}

/// The display the main window is on, as the host last reported it
/// (reactive); `None` where no host reports one, and before it does.
pub(crate) fn display() -> Option<Display> {
    displays()?.facts.get()
}

/// The host's last answer to a display-mode request (reactive).
pub(crate) fn mode_report() -> Option<ModeReport> {
    displays()?.report.get()
}

/// Asks the host for display mode `mode_id` (`None`: the system's own),
/// as request `request`; nothing before the observer mounts.
pub(crate) fn request_display_mode(props: DisplayModeProps) {
    if let Some(displays) = displays()
        && displays.request.get_untracked() != props
    {
        displays.request.set(props);
    }
}

/// Asks the host to hold the window in landscape (`true`) or to give the
/// orientation back; nothing before the observer mounts.
pub(crate) fn request_landscape(landscape: bool) {
    if let Some(displays) = displays()
        && displays.landscape.get_untracked() != landscape
    {
        displays.landscape.set(landscape);
    }
}

/// The name the device's user gave it, where the host reports one (reactive).
pub(crate) fn name() -> Option<String> {
    REPORTED.with(Cell::get)?.2.get()
}

fn accessibility() -> Accessibility {
    ACCESSIBILITY
        .with(Cell::get)
        .map(|a| a.get())
        .unwrap_or_default()
}

/// The panels' timeouts the system recommends now (reactive; nothing
/// until the host reports, and nothing off Android).
pub fn recommended() -> Recommended {
    accessibility().recommended
}

/// Whether assistive technology that moves through the controls at its
/// own pace runs now (reactive): a screen reader (TalkBack, VoiceOver,
/// Narrator, Orca, as NSH reports it), Android's Switch Access or iPadOS's
/// Switch Control. Panels then stay until the viewer hides them.
pub fn assistive() -> bool {
    screen_reader() || accessibility().switch_access
}

/// The host now (reactive): the build's platform, with the form factor
/// and the input the device reports. Off the UI thread, and before the
/// root mounts, it is the build's ([`crate::host::BUILT`]).
pub fn host() -> Host {
    let mut host = built();
    let Some((reported, ..)) = REPORTED.with(Cell::get) else {
        return host;
    };
    if crate::host::IPAD {
        host.form_factor = match idiom() {
            Idiom::Phone => FormFactor::Phone,
            Idiom::Tv => FormFactor::Tv,
            Idiom::Mac => FormFactor::Desktop,
            _ => FormFactor::Tablet,
        };
    }
    let report = reported.get();
    if let Some(form_factor) = report.form_factor {
        host.form_factor = form_factor;
    }
    if let Some(input) = report.input {
        host.input = input;
    }
    if report.decoders.is_some() {
        host.decoders = report.decoders;
    }
    host
}

/// The form reported by the Android host, once its observer has attached.
pub(crate) fn reported_android_form() -> Option<FormFactor> {
    if built().platform != Platform::Android {
        return None;
    }
    reported()?.form_factor
}

pub(crate) fn reported() -> Option<Report> {
    Some(REPORTED.with(Cell::get)?.0.get())
}

/// The current surface's size class (reactive: its size, the guide's
/// scale and the viewer's text size). Before the root mounts, and
/// off the UI thread, there is no window: expanded, the class that
/// leaves nothing out.
pub fn window_class() -> Class {
    if REPORTED.with(Cell::get).is_none() {
        return Class::Expanded;
    }
    Class::of(
        crate::kit::viewport::size().width.0,
        crate::kit::scale::now() * crate::kit::scale::text_factor(),
    )
}

/// Whether the system's clock counts 24 hours (reactive): Android's
/// 24-hour setting, else its locale's, and iPadOS's, as NSH receives them.
/// `None` before the root mounts and off the UI thread, where the system's
/// settings cannot be read.
pub fn system_24_hour() -> Option<bool> {
    REPORTED.with(Cell::get)?;
    Some(matches!(
        locale_settings().hour_cycle,
        nsh_core::platform::HourCycle::H23 | nsh_core::platform::HourCycle::H24
    ))
}

/// The build's host; in the headless scenarios of other platforms' gates,
/// the one `IPTV_TEST_PLATFORM` names (`android`, `ipad` or `tizen`), with
/// the form factor and input reports still applying
/// (`tests/app/record_now_hosts.rs`).
fn built() -> Host {
    #[cfg(feature = "test-support")]
    if let Some(name) = std::env::var_os("IPTV_TEST_PLATFORM") {
        let platform = match name.to_str() {
            Some("android") => Platform::Android,
            Some("ipad") => Platform::Ipad,
            Some("tizen") => Platform::Unknown,
            _ => panic!("IPTV_TEST_PLATFORM: android, ipad or tizen"),
        };
        return Host::of(platform);
    }
    crate::host::BUILT
}

/// A phone or a tablet: the device is held, and touched first.
pub fn handheld(form_factor: FormFactor) -> bool {
    matches!(form_factor, FormFactor::Phone | FormFactor::Tablet)
}

/// All three signals now (reactive).
pub fn current() -> Device {
    Device {
        host: host(),
        window: window_class(),
    }
}

/// Whether the native observer reports here: on Android, iPadOS, and in the
/// headless scenarios that simulate it (`tests/app/device_signals.rs`).
fn observed() -> bool {
    crate::host::ANDROID
        || crate::host::IPAD
        || (cfg!(feature = "test-support")
            && std::env::var_os("IPTV_TEST_DEVICE_SIGNALS").is_some())
}

/// The host's report of `data`: `{"form": "phone" | "tablet" | "tv" |
/// "desktop", "keyboard": bool, "dpad": bool, "decoders": number}`; a
/// field missing or not understood keeps what was reported before.
fn parse(data: &nsh_core::JsonValue, before: Report) -> Report {
    let form_factor = data["form"]
        .as_str()
        .and_then(FormFactor::from_name)
        .or(before.form_factor);
    let input = match (data["keyboard"].as_bool(), data["dpad"].as_bool()) {
        (Some(keyboard), Some(dpad)) => Some(Input { keyboard, dpad }),
        _ => before.input,
    };
    let decoders = data["decoders"]
        .as_u64()
        .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
        .or(before.decoders);
    Report {
        form_factor,
        input,
        decoders,
        direct_apk: data["directApk"].as_bool().or(before.direct_apk),
        direct_android_build: match data["directApk"].as_bool() {
            Some(true) => data["versionCode"]
                .as_u64()
                .zip(data["androidApi"].as_u64())
                .or(before.direct_android_build),
            Some(false) => None,
            None => before.direct_android_build,
        },
    }
}

/// One line for "Send logs": the active mode, how many modes, the
/// connection and the preference; never the sink's identity.
fn log_display(display: &Display) {
    let active = &display.active;
    log::info!(
        "iptv display: {}x{} {:.3} Hz (mode {}), {} modes, connection={} preference={} identified={}",
        active.width,
        active.height,
        active.hz,
        active.id,
        display.modes.len(),
        display.connection.wire(),
        display.preference.wire(),
        display.identity.is_some(),
    );
}

/// The host's accessibility report `data`: `{"controls_ms": number,
/// "text_ms": number, "switch_access": bool}`; a field missing or not
/// understood keeps what was reported before.
fn parse_accessibility(data: &nsh_core::JsonValue, before: Accessibility) -> Accessibility {
    let ms = |name: &str, before: u64| data[name].as_u64().unwrap_or(before);
    Accessibility {
        recommended: Recommended {
            controls_ms: ms("controls_ms", before.recommended.controls_ms),
            text_ms: ms("text_ms", before.recommended.text_ms),
        },
        switch_access: data["switch_access"]
            .as_bool()
            .unwrap_or(before.switch_access),
    }
}

/// Keeps the device's reports for [`host`] and [`recommended`]: on
/// Android and iPadOS, a zero-size native view (`tv.device`, `DeviceComponent.kt`)
/// that reports the form factor, connected input and accessibility
/// settings on attachment and when the host updates them. Mount once, in the main window's
/// root. Forward the other observer events to its owner for dispatch.
pub(crate) fn bridge(on_host_event: impl Fn(&NativeEvent) + Copy + 'static) -> View {
    let reported = signal(Report::default());
    let accessibility = signal(Accessibility::default());
    ACCESSIBILITY.with(|cell| cell.set(Some(accessibility)));
    let name = signal(None);
    let displays = Displays {
        facts: signal(None),
        report: signal(None),
        request: signal(DisplayModeProps::default()),
        landscape: signal(false),
    };
    REPORTED.with(|cell| cell.set(Some((reported, displays, name))));
    let observed = observed();
    view()
        .absolute()
        .w(px(0.0))
        .h(px(0.0))
        .pointer_events(PointerEvents::None)
        .child(when(
            move || observed,
            move || {
                native(DEVICE_VIEW)
                    .test_id("device-signals")
                    .absolute()
                    .w(px(0.0))
                    .h(px(0.0))
                    .pointer_events(PointerEvents::None)
                    .accessibility_elements_hidden(true)
                    .prop(DeviceProp::DisplayMode.wire(), move || {
                        serde_json::json!(displays.request.get())
                    })
                    .prop(DeviceProp::Landscape.wire(), move || {
                        serde_json::json!(displays.landscape.get())
                    })
                    .on_native_event(move |event: &NativeEvent| {
                        match DeviceEvent::decode(&event.name, &event.data) {
                            Ok(DeviceEvent::Accessibility(data)) => {
                                let next =
                                    parse_accessibility(&data, accessibility.get_untracked());
                                if next != accessibility.get_untracked() {
                                    log::info!(
                                        "iptv accessibility: controls={}ms text={}ms switch_access={}",
                                        next.recommended.controls_ms,
                                        next.recommended.text_ms,
                                        next.switch_access,
                                    );
                                    accessibility.set(next);
                                }
                            }
                            Ok(DeviceEvent::Device(data)) => {
                                if let Some(reported) = data["name"].as_str()
                                    && name.with_untracked(|n| n.as_deref() != Some(reported))
                                {
                                    name.set(Some(reported.to_owned()));
                                }
                                let next = parse(&data, reported.get_untracked());
                                if next != reported.get_untracked() {
                                    log::info!(
                                        "iptv device: {} keyboard={} dpad={} decoders={:?}",
                                        next.form_factor.map_or("unreported", FormFactor::name),
                                        next.input.is_some_and(|i| i.keyboard),
                                        next.input.is_some_and(|i| i.dpad),
                                        next.decoders,
                                    );
                                    reported.set(next);
                                }
                            }
                            Ok(DeviceEvent::Display(display)) => {
                                if displays.facts.with_untracked(|d| d.as_ref() != Some(&display))
                                {
                                    log_display(&display);
                                    displays.facts.set(Some(display));
                                }
                            }
                            Ok(DeviceEvent::DisplayMode(report)) => {
                                log::info!(
                                    "iptv display mode: request {} {} active={:?}",
                                    report.request,
                                    report.state.wire(),
                                    report.active,
                                );
                                displays.report.set(Some(report));
                            }
                            // Another observer report (`limits`) or a test probe's.
                            Ok(DeviceEvent::Limits(_)) | Err(DeviceEventError::UnknownName) => {
                                on_host_event(event);
                            }
                            Err(error) => log::info!("iptv device: {error}"),
                        }
                    })
            },
        ))
}

#[cfg(test)]
pub(crate) fn test_reporter() -> impl Fn(FormFactor, bool, bool) {
    let reported = signal(Report::default());
    let displays = Displays {
        facts: signal(None),
        report: signal(None),
        request: signal(DisplayModeProps::default()),
        landscape: signal(false),
    };
    let previous = REPORTED.replace(Some((reported, displays, signal(None))));
    cleanup(move || REPORTED.set(previous));
    move |form_factor, keyboard, dpad| {
        reported.set(Report {
            form_factor: Some(form_factor),
            input: Some(Input { keyboard, dpad }),
            ..Report::default()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(text: &str) -> nsh_core::JsonValue {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn a_report_replaces_what_it_names_and_keeps_the_rest() {
        let first = parse(
            &json(r#"{"form":"phone","keyboard":false,"dpad":true}"#),
            Report::default(),
        );
        assert_eq!(first.form_factor, Some(FormFactor::Phone));
        assert_eq!(
            first.input,
            Some(Input {
                keyboard: false,
                dpad: true
            })
        );
        // An unknown form keeps the last one; a full input replaces it.
        let second = parse(
            &json(r#"{"form":"watch","keyboard":true,"dpad":false}"#),
            first,
        );
        assert_eq!(second.form_factor, Some(FormFactor::Phone));
        assert_eq!(
            second.input,
            Some(Input {
                keyboard: true,
                dpad: false
            })
        );
        // Half an input report is not one.
        assert_eq!(parse(&json(r#"{"keyboard":false}"#), second), second);
        // A decoder count is kept until the next one.
        let third = parse(&json(r#"{"decoders":3}"#), second);
        assert_eq!(third.decoders, Some(3));
        assert_eq!(third.form_factor, second.form_factor);
        assert_eq!(parse(&json(r#"{"form":"tv"}"#), third).decoders, Some(3));
        assert_eq!(parse(&json(r#"{"decoders":-1}"#), third).decoders, Some(3));
    }

    #[test]
    fn android_distribution_is_unknown_until_explicitly_reported() {
        let unknown = parse(&json(r#"{"form":"tv"}"#), Report::default());
        assert_eq!(unknown.direct_apk, None);
        assert_eq!(unknown.direct_android_build, None);
        let incomplete = parse(&json(r#"{"directApk":true}"#), unknown);
        assert_eq!(incomplete.direct_apk, Some(true));
        assert_eq!(incomplete.direct_android_build, None);
        let direct = parse(
            &json(r#"{"directApk":true,"versionCode":42,"androidApi":36}"#),
            incomplete,
        );
        assert_eq!(direct.direct_android_build, Some((42, 36)));
        assert_eq!(
            parse(&json(r#"{"form":"tablet"}"#), direct).direct_apk,
            Some(true)
        );
        assert_eq!(
            parse(&json(r#"{"directApk":true,"versionCode":42}"#), direct).direct_android_build,
            Some((42, 36)),
            "a partial repeated report preserves the installed build"
        );
        let store = parse(&json(r#"{"directApk":false}"#), direct);
        assert_eq!(store.direct_apk, Some(false));
        assert_eq!(store.direct_android_build, None);
        assert_eq!(
            parse(&json(r#"{"decoders":2}"#), store).direct_apk,
            Some(false)
        );
    }

    #[test]
    fn an_accessibility_report_replaces_what_it_names() {
        let first = parse_accessibility(
            &json(r#"{"controls_ms":30000,"text_ms":10000,"switch_access":true}"#),
            Accessibility::default(),
        );
        assert_eq!(
            first,
            Accessibility {
                recommended: Recommended {
                    controls_ms: 30_000,
                    text_ms: 10_000,
                },
                switch_access: true,
            }
        );
        // A field missing or not understood keeps what came before.
        let second = parse_accessibility(&json(r#"{"switch_access":false,"text_ms":-1}"#), first);
        assert_eq!(second.recommended, first.recommended);
        assert!(!second.switch_access);
    }
}
