//! The `tv.device` wire contract: the zero-size observer each mobile host
//! mounts once in the main window (`DeviceComponent.kt` on Android,
//! `ios_device.rs` on iPadOS). Declared here, beside the player's, so its
//! names are written once on this side and the shared fixtures
//! (`fixtures/device-events.json`, `fixtures/device-props.json`) hold the
//! Android host to them (`DeviceContractTest.kt`).
//!
//! The older reports (`device`, `accessibility`, `limits`) are read
//! leniently by their owners in the app, field by field, a missing field
//! keeping what came before: only their names are declared here. The
//! display facts and the display-mode request are typed.
use std::fmt;

use serde_json::{Value, json};

use crate::wire::{wire_enum, wire_struct};

/// The device observer, registered by the Android and iPadOS hosts.
pub const DEVICE_VIEW: &str = "tv.device";

wire_enum! {
    /// Which event: its name on the wire.
    pub enum DeviceEventKind {
        /// Form factor, connected input, decoders, distribution
        /// (`iptv_app::wiring::device`).
        Device = "device",
        /// The accessibility settings panels follow.
        Accessibility = "accessibility",
        /// What can stop a capture (`capture_limits.rs`).
        Limits = "limits",
        /// The display the window is on: its modes and the system's
        /// frame-rate preference.
        Display = "display",
        /// What became of a `displayMode` request.
        DisplayMode = "displayMode",
    }
}

wire_enum! {
    /// How the display is connected to the screen showing the picture:
    /// `direct` for a built-in panel or a sink on the device's own HDMI
    /// port, `indirect` behind a receiver or a switch, `unknown` where the
    /// platform does not say (Android before 12, or a sink that reports
    /// nothing).
    pub enum Connection {
        Direct = "direct",
        Indirect = "indirect",
        Unknown = "unknown",
    }
}

wire_enum! {
    /// The system's "match content frame rate" preference (Android 12+):
    /// `unsupported` where the platform has none.
    pub enum MatchPreference {
        Never = "never",
        Seamless = "seamless",
        Always = "always",
        Unknown = "unknown",
        Unsupported = "unsupported",
    }
}

wire_enum! {
    /// An HDR type a display mode supports (Android 14+ reports them per
    /// mode).
    pub enum DisplayHdr {
        DolbyVision = "dolbyVision",
        Hdr10 = "hdr10",
        Hlg = "hlg",
        Hdr10Plus = "hdr10Plus",
    }
}

wire_enum! {
    /// What the host did with a `displayMode` request: `applied` once the
    /// mode is active (or the request cleared), `pending` while the
    /// window asks for a mode that is not active yet, `rejected` for a
    /// synchronous refusal (a mode the display does not have, a device
    /// that is not a TV). A request the system ignores stays `pending`:
    /// the app's policy times it out.
    pub enum ModeState {
        Applied = "applied",
        Pending = "pending",
        Rejected = "rejected",
    }
}

/// One mode of the display: `{ id, width, height, hz, hdr? }`. `hdr` is
/// absent where the platform does not report it (before Android 14, and
/// always for the active mode, which is one of `modes`).
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayMode {
    /// The platform's mode id (`Display.Mode.getModeId`): valid for this
    /// display while the app runs, never stored.
    pub id: u32,
    /// Physical size, in pixels.
    pub width: u32,
    pub height: u32,
    /// Refresh rate, as the platform reports it (59.94 arrives as
    /// 59.94006…).
    pub hz: f64,
    pub hdr: Option<Vec<DisplayHdr>>,
}

/// The `display` event: the display the window is on.
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    /// The sink's identity from its EDID (Android 12+'s product info);
    /// absent without one.
    pub identity: Option<String>,
    pub connection: Connection,
    /// The mode active now, at the display's current refresh rate; its HDR
    /// types are its entry's in `modes`.
    pub active: DisplayMode,
    /// Every mode the display supports.
    pub modes: Vec<DisplayMode>,
    pub preference: MatchPreference,
}

/// The `displayMode` event: the outcome of request `request`; `active` is
/// the mode active when it was sent, where known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModeReport {
    pub request: u64,
    pub state: ModeState,
    pub active: Option<u32>,
}

/// One event from the device observer.
#[derive(Clone, Debug, PartialEq)]
pub enum DeviceEvent {
    /// `device`, as sent: read by `wiring::device`.
    Device(Value),
    /// `accessibility`, as sent.
    Accessibility(Value),
    /// `limits`, as sent.
    Limits(Value),
    Display(Display),
    DisplayMode(ModeReport),
}

/// Why an event was not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceEventError {
    /// No event of the contract has this name (another component's, or
    /// a test probe's).
    UnknownName,
    /// A `display` without a readable active mode.
    NoActiveMode,
    /// A `displayMode` without its request or a state the contract has.
    NoModeReport,
}

impl fmt::Display for DeviceEventError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownName => f.write_str("not an event of the device contract"),
            Self::NoActiveMode => f.write_str("`display` has no readable `active` mode"),
            Self::NoModeReport => f.write_str("`displayMode` has no request or state"),
        }
    }
}

impl std::error::Error for DeviceEventError {}

impl DisplayMode {
    fn data(&self) -> Value {
        let mut data = json!({
            "id": self.id,
            "width": self.width,
            "height": self.height,
            "hz": self.hz,
        });
        if let Some(hdr) = &self.hdr {
            data["hdr"] = hdr.iter().map(|h| h.wire()).collect();
        }
        data
    }

    /// A mode with its id, size and a positive finite rate; `None`
    /// otherwise. An HDR type this contract does not name is left out.
    fn decode(data: &Value) -> Option<Self> {
        let whole = |key: &str| data[key].as_u64().and_then(|n| u32::try_from(n).ok());
        Some(Self {
            id: whole("id")?,
            width: whole("width")?,
            height: whole("height")?,
            hz: data["hz"]
                .as_f64()
                .filter(|hz| hz.is_finite() && *hz > 0.0)?,
            hdr: data["hdr"].as_array().map(|types| {
                types
                    .iter()
                    .filter_map(|t| t.as_str().and_then(DisplayHdr::from_wire))
                    .collect()
            }),
        })
    }
}

impl Display {
    fn data(&self) -> Value {
        let mut data = json!({
            "connection": self.connection.wire(),
            // HDR types are the modes' to say: the active mode is one.
            "active": DisplayMode { hdr: None, ..self.active.clone() }.data(),
            "modes": self.modes.iter().map(DisplayMode::data).collect::<Vec<_>>(),
            "preference": self.preference.wire(),
        });
        if let Some(identity) = &self.identity {
            data["identity"] = json!(identity);
        }
        data
    }

    /// Lenient where a later host could say more: a connection or a
    /// preference this contract does not name reads as `unknown`, a mode
    /// that cannot be read is left out. The active mode is required.
    fn decode(data: &Value) -> Result<Self, DeviceEventError> {
        let active = DisplayMode {
            hdr: None,
            ..DisplayMode::decode(&data["active"]).ok_or(DeviceEventError::NoActiveMode)?
        };
        Ok(Self {
            identity: data["identity"]
                .as_str()
                .filter(|identity| !identity.is_empty())
                .map(str::to_owned),
            connection: data["connection"]
                .as_str()
                .and_then(Connection::from_wire)
                .unwrap_or(Connection::Unknown),
            active,
            modes: data["modes"]
                .as_array()
                .map(|modes| modes.iter().filter_map(DisplayMode::decode).collect())
                .unwrap_or_default(),
            preference: data["preference"]
                .as_str()
                .and_then(MatchPreference::from_wire)
                .unwrap_or(MatchPreference::Unknown),
        })
    }
}

impl ModeReport {
    fn data(&self) -> Value {
        let mut data = json!({ "request": self.request, "state": self.state.wire() });
        if let Some(active) = self.active {
            data["active"] = json!(active);
        }
        data
    }

    fn decode(data: &Value) -> Result<Self, DeviceEventError> {
        Ok(Self {
            request: data["request"]
                .as_u64()
                .ok_or(DeviceEventError::NoModeReport)?,
            state: data["state"]
                .as_str()
                .and_then(ModeState::from_wire)
                .ok_or(DeviceEventError::NoModeReport)?,
            active: data["active"].as_u64().and_then(|n| u32::try_from(n).ok()),
        })
    }
}

impl DeviceEvent {
    pub fn kind(&self) -> DeviceEventKind {
        match self {
            Self::Device(_) => DeviceEventKind::Device,
            Self::Accessibility(_) => DeviceEventKind::Accessibility,
            Self::Limits(_) => DeviceEventKind::Limits,
            Self::Display(_) => DeviceEventKind::Display,
            Self::DisplayMode(_) => DeviceEventKind::DisplayMode,
        }
    }

    /// The event's data as the hosts send it.
    pub fn data(&self) -> Value {
        match self {
            Self::Device(data) | Self::Accessibility(data) | Self::Limits(data) => data.clone(),
            Self::Display(display) => display.data(),
            Self::DisplayMode(report) => report.data(),
        }
    }

    /// Its name and data: what a host emits.
    pub fn wire(&self) -> (&'static str, Value) {
        (self.kind().wire(), self.data())
    }

    /// The event `name` with `data`, from either host.
    pub fn decode(name: &str, data: &Value) -> Result<Self, DeviceEventError> {
        let kind = DeviceEventKind::from_wire(name).ok_or(DeviceEventError::UnknownName)?;
        Ok(match kind {
            DeviceEventKind::Device => Self::Device(data.clone()),
            DeviceEventKind::Accessibility => Self::Accessibility(data.clone()),
            DeviceEventKind::Limits => Self::Limits(data.clone()),
            DeviceEventKind::Display => Self::Display(Display::decode(data)?),
            DeviceEventKind::DisplayMode => Self::DisplayMode(ModeReport::decode(data)?),
        })
    }
}

wire_struct! {
    /// The `displayMode` prop: the display mode the app asks the window
    /// for. A host refuses a value it cannot read (not a request).
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct DisplayModeProps {
        /// The mode's id; `null`: the system's own choice.
        MODE_ID => mode_id: Option<u32> = "modeId",
        /// Higher for each new request, which the host's `displayMode`
        /// events name; the same mode asked again under a new number is
        /// asked again. 0 is the value at mount: nothing was asked, and no
        /// event answers it.
        REQUEST => request: u64 = "request",
    }
}

wire_enum! {
    /// One prop of the device observer.
    pub enum DeviceProp {
        DisplayMode = "displayMode",
        /// A bool: the app asks for the window in landscape (Sports, owner
        /// 2026-12-16), whatever the rotation lock says; false gives the
        /// orientation back. A request only: a host that cannot rotate, and
        /// Android 16 or later on a display 600 dp and wider, may ignore it.
        Landscape = "landscape",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events() -> Vec<Value> {
        serde_json::from_str(include_str!("../fixtures/device-events.json")).unwrap()
    }

    fn props() -> Value {
        serde_json::from_str(include_str!("../fixtures/device-props.json")).unwrap()
    }

    fn mode(id: u32, width: u32, height: u32, hz: f64, hdr: Option<&[DisplayHdr]>) -> DisplayMode {
        DisplayMode {
            id,
            width,
            height,
            hz,
            hdr: hdr.map(<[DisplayHdr]>::to_vec),
        }
    }

    /// The shared fixture's events, in its order: what the Kotlin host's
    /// test builds from its own typed events (`DeviceContractTest.kt`).
    fn expected() -> Vec<DeviceEvent> {
        use DisplayHdr::*;
        let hdr: &[DisplayHdr] = &[Hdr10, Hlg];
        vec![
            DeviceEvent::Display(Display {
                identity: Some("SYN:0001:2024".into()),
                connection: Connection::Direct,
                active: mode(1, 3840, 2160, 29.970_029_830_932_617, None),
                modes: vec![
                    mode(1, 3840, 2160, 29.970_029_830_932_617, Some(hdr)),
                    mode(2, 3840, 2160, 50.0, Some(hdr)),
                    mode(
                        3,
                        3840,
                        2160,
                        59.940_059_661_865_234,
                        Some(&[Hdr10, Hlg, DolbyVision]),
                    ),
                    mode(4, 3840, 2160, 60.0, Some(&[Hdr10Plus])),
                    mode(5, 1920, 1080, 60.0, Some(&[])),
                ],
                preference: MatchPreference::Seamless,
            }),
            DeviceEvent::Display(Display {
                identity: None,
                connection: Connection::Unknown,
                active: mode(7, 1920, 1080, 60.0, None),
                modes: vec![mode(7, 1920, 1080, 60.0, None)],
                preference: MatchPreference::Unsupported,
            }),
            DeviceEvent::Display(Display {
                identity: Some("SYN:0002:2023".into()),
                connection: Connection::Indirect,
                active: mode(2, 1920, 1080, 50.0, None),
                modes: vec![mode(2, 1920, 1080, 50.0, None)],
                preference: MatchPreference::Never,
            }),
            DeviceEvent::Display(Display {
                identity: Some("SYN:0003:2022".into()),
                connection: Connection::Direct,
                active: mode(1, 1920, 1080, 60.0, None),
                modes: vec![mode(1, 1920, 1080, 60.0, None)],
                preference: MatchPreference::Always,
            }),
            DeviceEvent::Display(Display {
                identity: None,
                connection: Connection::Unknown,
                active: mode(1, 1920, 1080, 60.0, None),
                modes: vec![mode(1, 1920, 1080, 60.0, None)],
                preference: MatchPreference::Unknown,
            }),
            DeviceEvent::DisplayMode(ModeReport {
                request: 7,
                state: ModeState::Applied,
                active: Some(3),
            }),
            DeviceEvent::DisplayMode(ModeReport {
                request: 8,
                state: ModeState::Pending,
                active: Some(1),
            }),
            DeviceEvent::DisplayMode(ModeReport {
                request: 9,
                state: ModeState::Rejected,
                active: None,
            }),
        ]
    }

    /// Each fixture event reads as its typed value and is written back as
    /// the same JSON; every value of the typed events' enums is in it.
    #[test]
    fn shared_android_fixture_is_the_exact_rust_event_format() {
        let fixture = events();
        let expected = expected();
        assert_eq!(fixture.len(), expected.len());
        for (entry, want) in fixture.iter().zip(&expected) {
            let name = entry["name"].as_str().unwrap();
            assert_eq!(entry.as_object().unwrap().len(), 2, "{entry}");
            assert_eq!(
                DeviceEvent::decode(name, &entry["data"]).as_ref(),
                Ok(want),
                "{entry}"
            );
            assert_eq!(want.wire(), (name, entry["data"].clone()), "{entry}");
        }
        let displays: Vec<_> = expected
            .iter()
            .filter_map(|e| match e {
                DeviceEvent::Display(d) => Some(d),
                _ => None,
            })
            .collect();
        for connection in Connection::ALL {
            assert!(displays.iter().any(|d| d.connection == *connection));
        }
        for preference in MatchPreference::ALL {
            assert!(displays.iter().any(|d| d.preference == *preference));
        }
        for hdr in DisplayHdr::ALL {
            assert!(
                displays
                    .iter()
                    .flat_map(|d| &d.modes)
                    .any(|m| m.hdr.as_ref().is_some_and(|h| h.contains(hdr))),
                "no `{}` mode",
                hdr.wire()
            );
        }
        for state in ModeState::ALL {
            assert!(
                expected
                    .iter()
                    .any(|e| matches!(e, DeviceEvent::DisplayMode(r) if r.state == *state))
            );
        }
    }

    /// The reports the app reads leniently pass through as sent.
    #[test]
    fn the_older_reports_pass_through() {
        for (name, kind) in [
            ("device", DeviceEventKind::Device),
            ("accessibility", DeviceEventKind::Accessibility),
            ("limits", DeviceEventKind::Limits),
        ] {
            let data = json!({ "form": "tv", "anything": 3 });
            let event = DeviceEvent::decode(name, &data).unwrap();
            assert_eq!(event.kind(), kind);
            assert_eq!(event.wire(), (name, data));
        }
        assert_eq!(
            DeviceEvent::decode("accountStreams", &json!({})),
            Err(DeviceEventError::UnknownName)
        );
        assert_eq!(
            DeviceEvent::decode("Display", &json!({})),
            Err(DeviceEventError::UnknownName),
            "names are exact"
        );
    }

    /// What a later host could add reads as unknown or is left out; what
    /// the app needs is required.
    #[test]
    fn a_display_is_read_leniently_but_needs_its_active_mode() {
        let decode = |data: Value| DeviceEvent::decode("display", &data);
        let active = json!({ "id": 1, "width": 1920, "height": 1080, "hz": 50.0 });
        let Ok(DeviceEvent::Display(display)) = decode(json!({
            "identity": "",
            "connection": "wireless",
            "active": active,
            "modes": [
                active,
                { "id": 2, "width": 1920, "height": 1080, "hz": 0.0 },
                { "id": 3, "width": 1920, "hz": 60.0 },
                { "id": 4, "width": 1920, "height": 1080, "hz": 60.0, "hdr": ["hdr10", "hdr12"] },
            ],
            "preference": "sometimes",
        })) else {
            panic!("a display");
        };
        assert_eq!(display.identity, None, "an empty identity is none");
        assert_eq!(display.connection, Connection::Unknown);
        assert_eq!(display.preference, MatchPreference::Unknown);
        assert_eq!(
            display.modes.iter().map(|m| m.id).collect::<Vec<_>>(),
            [1, 4],
            "unreadable modes are left out"
        );
        assert_eq!(display.modes[1].hdr, Some(vec![DisplayHdr::Hdr10]));

        assert_eq!(
            decode(json!({ "modes": [] })),
            Err(DeviceEventError::NoActiveMode)
        );
        assert_eq!(
            decode(json!({ "active": { "id": 1, "width": 1920, "height": 1080 } })),
            Err(DeviceEventError::NoActiveMode)
        );
        // HDR types on the active mode are not the contract's: dropped on
        // the way in and never sent.
        let Ok(DeviceEvent::Display(hdr_active)) = decode(json!({
            "active": { "id": 1, "width": 1920, "height": 1080, "hz": 50.0, "hdr": ["hlg"] },
        })) else {
            panic!("a display");
        };
        assert_eq!(hdr_active.active.hdr, None);
        let with_hdr = Display {
            active: DisplayMode {
                hdr: Some(vec![DisplayHdr::Hlg]),
                ..hdr_active.active.clone()
            },
            ..hdr_active
        };
        let sent = DeviceEvent::Display(with_hdr).data();
        let mut keys: Vec<_> = sent["active"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, ["height", "hz", "id", "width"]);
        let report = |data: Value| DeviceEvent::decode("displayMode", &data);
        assert_eq!(
            report(json!({ "state": "applied" })),
            Err(DeviceEventError::NoModeReport)
        );
        assert_eq!(
            report(json!({ "request": 3, "state": "done" })),
            Err(DeviceEventError::NoModeReport)
        );
        assert_eq!(
            DeviceEventError::NoActiveMode.to_string(),
            "`display` has no readable `active` mode"
        );
    }

    #[test]
    fn shared_android_props_fixture_is_the_exact_rust_wire_format() {
        let fixture = props();
        let mut names: Vec<_> = fixture.as_object().unwrap().keys().cloned().collect();
        names.sort_unstable();
        let mut declared: Vec<_> = DeviceProp::ALL.iter().map(|p| p.wire()).collect();
        declared.sort_unstable();
        assert_eq!(names, declared);
        let request: DisplayModeProps =
            serde_json::from_value(fixture["displayMode"].clone()).unwrap();
        assert_eq!(
            request,
            DisplayModeProps {
                mode_id: Some(3),
                request: 7
            }
        );
        assert_eq!(
            serde_json::to_value(request).unwrap(),
            fixture["displayMode"]
        );
        let mut fields: Vec<_> = fixture["displayMode"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        fields.sort_unstable();
        let mut declared = DisplayModeProps::FIELDS.to_vec();
        declared.sort_unstable();
        assert_eq!(fields, declared);
        // No mode: the system's own choice, sent as null.
        assert_eq!(
            serde_json::to_value(DisplayModeProps::default()).unwrap(),
            json!({ "modeId": null, "request": 0 })
        );
        assert_eq!(fixture["landscape"], json!(true));
    }
}
