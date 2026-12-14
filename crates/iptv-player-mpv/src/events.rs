//! The events of `tv.player`: what a host tells its app, typed. The mpv
//! adapter writes them with [`PlayerEvent::wire`], the shell reads either
//! host's with [`PlayerEvent::decode`].
use std::fmt;

use iptv_core::playback::PlayerState;
use iptv_core::tracks::Tracks;
use serde_json::{Value, json};

use crate::tracks::{parse_tracks, tracks_data};
use crate::wire::wire_enum;

wire_enum! {
    /// Which event: its name on the wire.
    pub enum PlayerEventKind {
        State = "state",
        Size = "size",
        FirstRender = "firstRender",
        PictureLost = "pictureLost",
        Error = "error",
        Reauthorize = "reauthorize",
        Position = "position",
        Timeline = "timeline",
        Tracks = "tracks",
        Format = "format",
        Pip = "pip",
        PipAction = "pipAction",
        Audio = "audio",
        Pacing = "pacing",
    }
}

wire_enum! {
    /// The HDR type of the selected video format (`pacing`). 8-bit video
    /// with no colour description is `sdr`; `unknown` is a 10-bit or Dolby
    /// Vision codec without transfer information.
    pub enum Hdr {
        Sdr = "sdr",
        Hdr10 = "hdr10",
        Hlg = "hlg",
        DolbyVision = "dolbyVision",
        Unknown = "unknown",
    }
}

/// `pacing`: how the video renderer paced one source over the last window
/// (Android). Rates are per second over the window; `gate_skips` and
/// `forced` are counts in it (JSON integers). Sent every 5 s while playing,
/// at once when the measured family or exact rate changes, and once when
/// the stream closes.
#[derive(Clone, Debug, PartialEq)]
pub struct Pacing {
    /// The source the window measured.
    pub token: u64,
    /// The rate to show: an exact measured rate, else the declared one,
    /// else the measured family. Absent while none is known.
    pub fps: Option<f64>,
    /// The exact rate measured from the frames' timestamps; never a
    /// declared one. Absent until the meter has one.
    pub measured: Option<f64>,
    pub hdr: Hdr,
    /// Playback speed at the end of the window.
    pub speed: f64,
    /// The window saw no buffering, pause, seek or speed other than 1.0.
    pub clean: bool,
    /// Frames out of the decoder, duplicate timestamps excluded.
    pub decoded: f64,
    /// Frames released to the surface.
    pub rendered: f64,
    /// Frames the codec reported rendered (API 34+ only, when trusted).
    pub presented: Option<f64>,
    /// Fraction of sampled codec intervals outside the source cadence.
    pub uneven_share: Option<f64>,
    /// Releases the frame gate withheld in the window.
    pub gate_skips: u64,
    /// Releases Media3 forced past the gate in the window.
    pub forced: u64,
}

wire_enum! {
    /// What happened to the host's audio (`iptv_core::interruption`).
    pub enum AudioChange {
        FocusLoss = "focusLoss",
        FocusLossTransient = "focusLossTransient",
        FocusGain = "focusGain",
        Noisy = "noisy",
    }
}

impl AudioChange {
    /// The core policy's name for it.
    pub fn interruption(self) -> iptv_core::interruption::Interruption {
        use iptv_core::interruption::Interruption;
        match self {
            Self::FocusLoss => Interruption::FocusLoss,
            Self::FocusLossTransient => Interruption::FocusLossTransient,
            Self::FocusGain => Interruption::FocusGain,
            Self::Noisy => Interruption::Noisy,
        }
    }
}

wire_enum! {
    /// A button of Android's picture-in-picture window.
    pub enum PipAction {
        Play = "play",
        Pause = "pause",
        Next = "next",
        Previous = "previous",
    }
}

/// One event from a player.
#[derive(Clone, Debug, PartialEq)]
pub enum PlayerEvent {
    /// `state` {state}.
    State(PlayerState),
    /// Foreground return requests fresh authority for this exact source token.
    Reauthorize { token: u64, allowed: bool },
    /// `size` {width, height}: the video's, in pixels.
    Size { width: u64, height: u64 },
    /// Current-source frame submitted to a native renderer. A host can report a
    /// new first frame for the same source after [`Self::PictureLost`]. This is not
    /// a display presentation/scanout timestamp. Unsupported hosts omit it;
    /// ready/size events must never stand in for this evidence.
    FirstRender { token: u64 },
    /// The renderer released the current source's picture, for example when
    /// Tizen closed AVPlay on hide and will reopen it with the same token.
    PictureLost { token: u64 },
    /// `error` {code, http?}: Media3's code name (`?` when the host gave
    /// none) and the HTTP status behind it.
    Error { code: String, http: Option<u16> },
    /// `position` {ms}, from where the source opened.
    Position { ms: u64 },
    /// Seek acknowledgement and source-relative timeline for on-demand media.
    Timeline {
        token: u64,
        seek_id: u64,
        ms: u64,
        duration_ms: Option<u64>,
        seekable: bool,
    },
    /// `tracks`: the open stream's, and what plays.
    Tracks(Tracks),
    /// `format` {fps?, channels?}: whichever the host knows by now.
    Format {
        fps: Option<f64>,
        channels: Option<u32>,
    },
    /// `pip` {supported, tv, active}: picture in picture as the host has it.
    Pip {
        supported: bool,
        tv: bool,
        active: bool,
    },
    /// `pipAction` {action}.
    PipAction(PipAction),
    /// `audio` {change}: the audio focus or route changed (Android).
    Audio(AudioChange),
    /// `pacing`: frame pacing and the measured frame rate of one source.
    Pacing(Pacing),
}

/// Why an event was not read, with what was in it: the shell still does
/// with these what it did before the events were typed (`video.rs`), so a
/// host outside the contract is seen exactly as it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayerEventError {
    /// No event of the contract has this name.
    UnknownName,
    /// A `state` that names none of the contract's states: the name it gave
    /// (`?` when it gave none). Android's host says `unknown` for a Media3
    /// state outside the four.
    UnknownState(String),
    /// A `size` without two whole numbers: each as it came, as JSON.
    NoSize { width: String, height: String },
    /// A `position` without its `ms`.
    NoPosition,
    /// A native event without a positive originating source token.
    NoRenderToken,
    /// A `pipAction` that names none of the window's buttons: the name it
    /// gave (`?` when it gave none).
    UnknownAction(String),
    /// An `audio` that names no change: the name it gave (`?` when none).
    UnknownAudio(String),
    /// A `pacing` without one of its required fields: that field's name.
    NoPacing(&'static str),
}

impl fmt::Display for PlayerEventError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownName => f.write_str("not an event of the player contract"),
            Self::UnknownState(name) => write!(f, "`state` names no state: {name}"),
            Self::NoSize { width, height } => {
                write!(f, "`size` is not two whole numbers: {width}×{height}")
            }
            Self::NoPosition => f.write_str("`position` has no `ms`"),
            Self::NoRenderToken => f.write_str("player event has no positive source token"),
            Self::UnknownAction(name) => write!(f, "`pipAction` names no button: {name}"),
            Self::UnknownAudio(name) => write!(f, "`audio` names no change: {name}"),
            Self::NoPacing(field) => write!(f, "`pacing` has no `{field}`"),
        }
    }
}

impl std::error::Error for PlayerEventError {}

impl PlayerEvent {
    pub fn kind(&self) -> PlayerEventKind {
        match self {
            Self::State(_) => PlayerEventKind::State,
            Self::Reauthorize { .. } => PlayerEventKind::Reauthorize,
            Self::Size { .. } => PlayerEventKind::Size,
            Self::FirstRender { .. } => PlayerEventKind::FirstRender,
            Self::PictureLost { .. } => PlayerEventKind::PictureLost,
            Self::Error { .. } => PlayerEventKind::Error,
            Self::Position { .. } => PlayerEventKind::Position,
            Self::Timeline { .. } => PlayerEventKind::Timeline,
            Self::Tracks(_) => PlayerEventKind::Tracks,
            Self::Format { .. } => PlayerEventKind::Format,
            Self::Pip { .. } => PlayerEventKind::Pip,
            Self::PipAction(_) => PlayerEventKind::PipAction,
            Self::Audio(_) => PlayerEventKind::Audio,
            Self::Pacing(_) => PlayerEventKind::Pacing,
        }
    }

    /// The event's data as the hosts send it.
    pub fn data(&self) -> Value {
        match self {
            Self::State(state) => json!({ "state": state.name() }),
            Self::Reauthorize { token, allowed } => json!({ "token": token, "allowed": allowed }),
            Self::Size { width, height } => json!({ "width": width, "height": height }),
            Self::FirstRender { token } | Self::PictureLost { token } => json!({ "token": token }),
            Self::Error { code, http } => {
                let mut data = json!({ "code": code });
                if let Some(status) = http {
                    data["http"] = json!(status);
                }
                data
            }
            Self::Position { ms } => json!({ "ms": ms }),
            Self::Timeline {
                token,
                seek_id,
                ms,
                duration_ms,
                seekable,
            } => {
                json!({ "token": token, "seekId": seek_id, "ms": ms, "durationMs": duration_ms, "seekable": seekable })
            }
            Self::Tracks(tracks) => tracks_data(tracks),
            Self::Format { fps, channels } => {
                let mut data = serde_json::Map::new();
                if let Some(fps) = fps {
                    data.insert("fps".into(), json!(fps));
                }
                if let Some(channels) = channels {
                    data.insert("channels".into(), json!(channels));
                }
                Value::Object(data)
            }
            Self::Pip {
                supported,
                tv,
                active,
            } => json!({ "supported": supported, "tv": tv, "active": active }),
            Self::PipAction(action) => json!({ "action": action.wire() }),
            Self::Audio(change) => json!({ "change": change.wire() }),
            Self::Pacing(pacing) => pacing.data(),
        }
    }

    /// Its name and data: what a host emits.
    pub fn wire(&self) -> (&'static str, Value) {
        (self.kind().wire(), self.data())
    }

    /// The event `name` with `data`, from either host. What the contract
    /// marks optional may be missing (`http`, `fps`, `channels`, a track's
    /// details, an unset `pip` flag); an error is never lost for want of a
    /// code. What cannot be read otherwise comes back as the
    /// [`PlayerEventError`] that says what it held.
    pub fn decode(name: &str, data: &Value) -> Result<Self, PlayerEventError> {
        let kind = PlayerEventKind::from_wire(name).ok_or(PlayerEventError::UnknownName)?;
        let flag = |key: &str| data[key].as_bool().unwrap_or(false);
        let positive_token = || {
            data["token"]
                .as_u64()
                .filter(|token| *token > 0)
                .ok_or(PlayerEventError::NoRenderToken)
        };
        Ok(match kind {
            PlayerEventKind::State => {
                let name = data["state"].as_str().unwrap_or("?");
                let state = PlayerState::parse(name)
                    .ok_or_else(|| PlayerEventError::UnknownState(name.to_owned()))?;
                Self::State(state)
            }
            PlayerEventKind::Size => {
                let (width, height) = (&data["width"], &data["height"]);
                match (width.as_u64(), height.as_u64()) {
                    // Keep the wire values for diagnostics. The shell narrows
                    // its layout dimensions, as it did before decoding here.
                    (Some(width), Some(height)) => Self::Size { width, height },
                    _ => {
                        return Err(PlayerEventError::NoSize {
                            width: width.to_string(),
                            height: height.to_string(),
                        });
                    }
                }
            }
            PlayerEventKind::FirstRender => Self::FirstRender {
                token: positive_token()?,
            },
            PlayerEventKind::PictureLost => Self::PictureLost {
                token: positive_token()?,
            },
            PlayerEventKind::Reauthorize => Self::Reauthorize {
                token: positive_token()?,
                allowed: data["allowed"].as_bool().unwrap_or(false),
            },
            PlayerEventKind::Error => Self::Error {
                code: data["code"].as_str().unwrap_or("?").to_owned(),
                http: data["http"].as_u64().and_then(|h| u16::try_from(h).ok()),
            },
            PlayerEventKind::Position => Self::Position {
                ms: data["ms"].as_u64().ok_or(PlayerEventError::NoPosition)?,
            },
            PlayerEventKind::Timeline => Self::Timeline {
                token: data["token"].as_u64().ok_or(PlayerEventError::NoPosition)?,
                seek_id: data["seekId"]
                    .as_u64()
                    .ok_or(PlayerEventError::NoPosition)?,
                ms: data["ms"].as_u64().ok_or(PlayerEventError::NoPosition)?,
                duration_ms: data["durationMs"].as_u64().filter(|value| *value > 0),
                seekable: flag("seekable"),
            },
            PlayerEventKind::Tracks => Self::Tracks(parse_tracks(data)),
            PlayerEventKind::Format => Self::Format {
                fps: data["fps"].as_f64(),
                channels: data["channels"]
                    .as_u64()
                    .map(|c| u32::try_from(c).unwrap_or(0)),
            },
            PlayerEventKind::Pip => Self::Pip {
                supported: flag("supported"),
                tv: flag("tv"),
                active: flag("active"),
            },
            PlayerEventKind::PipAction => {
                let name = data["action"].as_str().unwrap_or("?");
                let action = PipAction::from_wire(name)
                    .ok_or_else(|| PlayerEventError::UnknownAction(name.to_owned()))?;
                Self::PipAction(action)
            }
            PlayerEventKind::Audio => {
                let name = data["change"].as_str().unwrap_or("?");
                let change = AudioChange::from_wire(name)
                    .ok_or_else(|| PlayerEventError::UnknownAudio(name.to_owned()))?;
                Self::Audio(change)
            }
            PlayerEventKind::Pacing => Self::Pacing(Pacing::decode(data)?),
        })
    }
}

impl Pacing {
    fn data(&self) -> Value {
        let mut data = json!({
            "token": self.token,
            "hdr": self.hdr.wire(),
            "speed": self.speed,
            "clean": self.clean,
            "decoded": self.decoded,
            "rendered": self.rendered,
            "gateSkips": self.gate_skips,
            "forced": self.forced,
        });
        for (key, value) in [
            ("fps", self.fps),
            ("measured", self.measured),
            ("presented", self.presented),
            ("unevenShare", self.uneven_share),
        ] {
            if let Some(value) = value {
                data[key] = json!(value);
            }
        }
        data
    }

    /// A rate is a finite number of frames a second above zero; a count
    /// is a whole number. An HDR type this contract does not name reads as
    /// `unknown`, which keeps a later host's type from enabling anything;
    /// one that is missing is an error. A window at a speed other than 1.0
    /// is never clean, whatever the host said.
    fn decode(data: &Value) -> Result<Self, PlayerEventError> {
        let token = data["token"]
            .as_u64()
            .filter(|token| *token > 0)
            .ok_or(PlayerEventError::NoRenderToken)?;
        let number = |key: &'static str| {
            data[key]
                .as_f64()
                .filter(|value| value.is_finite() && *value >= 0.0)
                .ok_or(PlayerEventError::NoPacing(key))
        };
        let rate = |key: &str| {
            data[key]
                .as_f64()
                .filter(|value| value.is_finite() && *value > 0.0)
        };
        let count = |key: &'static str| data[key].as_u64().ok_or(PlayerEventError::NoPacing(key));
        let speed = number("speed")?;
        Ok(Self {
            token,
            fps: rate("fps"),
            measured: rate("measured"),
            hdr: data["hdr"]
                .as_str()
                .map(|name| Hdr::from_wire(name).unwrap_or(Hdr::Unknown))
                .ok_or(PlayerEventError::NoPacing("hdr"))?,
            speed,
            clean: data["clean"]
                .as_bool()
                .ok_or(PlayerEventError::NoPacing("clean"))?
                // Exact: Media3 reports normal speed as 1.0f, which widens exactly.
                && speed == 1.0,
            decoded: number("decoded")?,
            rendered: number("rendered")?,
            presented: data["presented"]
                .as_f64()
                .filter(|value| value.is_finite() && *value >= 0.0),
            uneven_share: data["unevenShare"]
                .as_f64()
                .filter(|value| (0.0..=1.0).contains(value)),
            gate_skips: count("gateSkips")?,
            forced: count("forced")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use iptv_core::tracks::{AudioTrack, TextTrack, VideoTrack};

    use super::*;

    /// The shared fixture's events, in its order: what the Kotlin host's
    /// test builds from its own typed events (`PlayerContractTest.kt`).
    fn expected() -> Vec<PlayerEvent> {
        let tracks = Tracks {
            video: vec![
                VideoTrack {
                    id: "0:0".into(),
                    label: "HD".into(),
                    width: 1280,
                    height: 720,
                    fps: 50.0,
                    bitrate: 2_500_000,
                },
                VideoTrack {
                    id: "0:1".into(),
                    ..VideoTrack::default()
                },
            ],
            audio: vec![
                AudioTrack {
                    id: "1:0".into(),
                    label: "Commentary".into(),
                    language: "eng".into(),
                    channels: 2,
                    codec: "audio/mp4a-latm".into(),
                },
                AudioTrack {
                    id: "1:1".into(),
                    ..AudioTrack::default()
                },
            ],
            text: vec![TextTrack {
                id: "2:0".into(),
                label: "Synthetic".into(),
                language: "fre".into(),
            }],
            selected_video: Some("0:1".into()),
            selected_audio: Some("1:0".into()),
            selected_text: Some("2:0".into()),
        };
        let error = |code: &str, http| PlayerEvent::Error {
            code: code.to_owned(),
            http,
        };
        let format = |fps, channels| PlayerEvent::Format { fps, channels };
        vec![
            PlayerEvent::State(PlayerState::Idle),
            PlayerEvent::State(PlayerState::Buffering),
            PlayerEvent::State(PlayerState::Ready),
            PlayerEvent::State(PlayerState::Ended),
            PlayerEvent::Size {
                width: 1280,
                height: 720,
            },
            PlayerEvent::Reauthorize {
                token: 37,
                allowed: true,
            },
            error("ERROR_CODE_IO_BAD_HTTP_STATUS", Some(404)),
            error("ERROR_CODE_IO_NETWORK_CONNECTION_FAILED", None),
            PlayerEvent::Position { ms: 4000 },
            PlayerEvent::Timeline {
                token: 37,
                seek_id: 9,
                ms: 12345,
                duration_ms: Some(120000),
                seekable: true,
            },
            PlayerEvent::FirstRender { token: 37 },
            PlayerEvent::Tracks(tracks),
            PlayerEvent::Tracks(Tracks::default()),
            format(Some(25.0), Some(2)),
            format(Some(50.0), None),
            format(None, Some(6)),
            PlayerEvent::Pip {
                supported: true,
                tv: false,
                active: true,
            },
            PlayerEvent::PipAction(PipAction::Play),
            PlayerEvent::PipAction(PipAction::Pause),
            PlayerEvent::PipAction(PipAction::Next),
            PlayerEvent::PipAction(PipAction::Previous),
            PlayerEvent::Audio(AudioChange::FocusLoss),
            PlayerEvent::Audio(AudioChange::FocusLossTransient),
            PlayerEvent::Audio(AudioChange::FocusGain),
            PlayerEvent::Audio(AudioChange::Noisy),
            pacing(37, Some(59.94), Some(59.94), Hdr::Sdr, 1.0, true),
            PlayerEvent::Pacing(Pacing {
                token: 37,
                fps: Some(50.0),
                measured: None,
                hdr: Hdr::Hdr10,
                speed: 1.05,
                clean: false,
                decoded: 50.0,
                rendered: 29.8,
                presented: None,
                uneven_share: None,
                gate_skips: 101,
                forced: 0,
            }),
            idle_pacing(38, None, Hdr::Hlg, 1.0, 0),
            PlayerEvent::Pacing(Pacing {
                token: 38,
                fps: Some(25.0),
                measured: None,
                hdr: Hdr::DolbyVision,
                speed: 1.0,
                clean: true,
                decoded: 25.0,
                rendered: 25.0,
                presented: Some(25.0),
                uneven_share: None,
                gate_skips: 0,
                forced: 0,
            }),
            PlayerEvent::Pacing(Pacing {
                measured: Some(29.97),
                ..pacing_of(idle_pacing(39, Some(29.97), Hdr::Unknown, 0.0, 2))
            }),
        ]
    }

    fn pacing(
        token: u64,
        fps: Option<f64>,
        measured: Option<f64>,
        hdr: Hdr,
        speed: f64,
        clean: bool,
    ) -> PlayerEvent {
        PlayerEvent::Pacing(Pacing {
            token,
            fps,
            measured,
            hdr,
            speed,
            clean,
            decoded: 59.94,
            rendered: 29.97,
            presented: Some(29.95),
            uneven_share: None,
            gate_skips: 150,
            forced: 1,
        })
    }

    /// A window in which nothing played.
    fn idle_pacing(token: u64, fps: Option<f64>, hdr: Hdr, speed: f64, forced: u64) -> PlayerEvent {
        PlayerEvent::Pacing(Pacing {
            token,
            fps,
            measured: None,
            hdr,
            speed,
            clean: false,
            decoded: 0.0,
            rendered: 0.0,
            presented: None,
            uneven_share: None,
            gate_skips: 0,
            forced,
        })
    }

    fn pacing_of(event: PlayerEvent) -> Pacing {
        match event {
            PlayerEvent::Pacing(pacing) => pacing,
            other => panic!("not pacing: {other:?}"),
        }
    }

    fn fixture() -> Vec<Value> {
        serde_json::from_str(include_str!("../fixtures/player-events.json")).unwrap()
    }

    /// Each fixture event reads as its typed value and is written back as
    /// the same JSON; the fixture leaves no shared Android event out.
    /// `pictureLost`, which Android does not send, is tested separately.
    #[test]
    fn shared_android_fixture_is_the_exact_rust_event_format() {
        let fixture = fixture();
        let expected = expected();
        assert_eq!(fixture.len(), expected.len());
        for (entry, want) in fixture.iter().zip(&expected) {
            let name = entry["name"].as_str().unwrap();
            assert_eq!(
                entry.as_object().unwrap().len(),
                2,
                "name and data: {entry}"
            );
            let got = PlayerEvent::decode(name, &entry["data"]);
            assert_eq!(got.as_ref(), Ok(want), "{entry}");
            assert_eq!(want.wire(), (name, entry["data"].clone()), "{entry}");
        }
        for kind in PlayerEventKind::ALL {
            if *kind == PlayerEventKind::PictureLost {
                continue;
            }
            assert!(
                expected.iter().any(|e| e.kind() == *kind),
                "no `{}` event in the fixture",
                kind.wire()
            );
        }
        for action in PipAction::ALL {
            let event = PlayerEvent::PipAction(*action);
            assert!(expected.contains(&event), "no `{}` action", action.wire());
        }
        for change in AudioChange::ALL {
            let event = PlayerEvent::Audio(*change);
            assert!(expected.contains(&event), "no `{}` change", change.wire());
        }
        for hdr in Hdr::ALL {
            assert!(
                expected
                    .iter()
                    .any(|e| matches!(e, PlayerEvent::Pacing(p) if p.hdr == *hdr)),
                "no `{}` pacing",
                hdr.wire()
            );
        }
    }

    /// What the contract marks optional may be missing.
    #[test]
    fn optional_event_data_may_be_missing() {
        let decode = |name, data: Value| PlayerEvent::decode(name, &data);
        assert_eq!(
            decode("error", json!({})),
            Ok(PlayerEvent::Error {
                code: "?".into(),
                http: None
            }),
            "an error is never lost"
        );
        assert_eq!(
            decode("error", json!({ "code": "E", "http": 70_000 })),
            Ok(PlayerEvent::Error {
                code: "E".into(),
                http: None
            }),
            "not an HTTP status"
        );
        assert_eq!(
            decode("format", json!({})),
            Ok(PlayerEvent::Format {
                fps: None,
                channels: None
            })
        );
        assert_eq!(
            decode("pip", json!({ "supported": true })),
            Ok(PlayerEvent::Pip {
                supported: true,
                tv: false,
                active: false
            })
        );
        assert_eq!(
            decode("tracks", Value::Null),
            Ok(PlayerEvent::Tracks(Tracks::default()))
        );
    }

    /// A name outside the contract is told apart from an event of it that
    /// cannot be read, and each of those says what it held: the shell does
    /// with it what it did before the events were typed.
    #[test]
    fn what_cannot_be_read_says_what_it_held() {
        let decode = |name, data: Value| PlayerEvent::decode(name, &data);
        let state = |name: &str| Err(PlayerEventError::UnknownState(name.to_owned()));
        let size = |width: &str, height: &str| {
            Err(PlayerEventError::NoSize {
                width: width.to_owned(),
                height: height.to_owned(),
            })
        };
        let action = |name: &str| Err(PlayerEventError::UnknownAction(name.to_owned()));
        assert_eq!(
            decode("unknown", json!({})),
            Err(PlayerEventError::UnknownName)
        );
        assert_eq!(
            decode("pipaction", json!({ "action": "play" })),
            Err(PlayerEventError::UnknownName),
            "names are exact"
        );

        // Android's host says `unknown` for a Media3 state outside the
        // four: the name stays, for the status line.
        assert_eq!(
            decode("state", json!({ "state": "unknown" })),
            state("unknown")
        );
        assert_eq!(decode("state", json!({ "state": "Ready" })), state("Ready"));
        assert_eq!(decode("state", json!({})), state("?"));
        assert_eq!(decode("state", json!({ "state": 3 })), state("?"));

        // A size is two whole numbers; anything else is kept as it came.
        assert_eq!(decode("size", json!({})), size("null", "null"));
        assert_eq!(
            decode("size", json!({ "width": 1280 })),
            size("1280", "null")
        );
        assert_eq!(
            decode("size", json!({ "width": 1280.5, "height": "720" })),
            size("1280.5", "\"720\"")
        );
        assert_eq!(
            decode("size", json!({ "width": -1, "height": 720 })),
            size("-1", "720")
        );

        assert_eq!(
            decode("position", json!({})),
            Err(PlayerEventError::NoPosition)
        );
        assert_eq!(
            decode("position", json!({ "ms": -1 })),
            Err(PlayerEventError::NoPosition)
        );
        assert_eq!(
            decode("pipAction", json!({ "action": "rewind" })),
            action("rewind")
        );
        assert_eq!(decode("pipAction", json!({})), action("?"));
        assert_eq!(
            decode("audio", json!({ "change": "duck" })),
            Err(PlayerEventError::UnknownAudio("duck".into()))
        );
        assert_eq!(
            PlayerEventError::UnknownAction("rewind".into()).to_string(),
            "`pipAction` names no button: rewind"
        );
    }

    /// The shell never asked a size to be above zero or to fit 32 bits:
    /// any two whole numbers are a size, as they were.
    #[test]
    fn any_two_whole_numbers_are_a_size() {
        let decode = |width: u64, height: u64| {
            PlayerEvent::decode("size", &json!({ "width": width, "height": height }))
        };
        let size = |width, height| Ok(PlayerEvent::Size { width, height });
        assert_eq!(decode(0, 720), size(0, 720));
        assert_eq!(decode(0, 0), size(0, 0));
        assert_eq!(decode(u64::from(u32::MAX), 1), size(u64::from(u32::MAX), 1));
        assert_eq!(decode((1 << 32) + 1280, 720), size((1 << 32) + 1280, 720));
    }
}

#[cfg(test)]
mod pacing_tests {
    use super::*;

    fn full() -> Value {
        json!({
            "token": 9, "fps": 50.0, "measured": 50.0, "hdr": "sdr", "speed": 1.0,
            "clean": true, "decoded": 50.0, "rendered": 29.97, "presented": 29.9,
            "gateSkips": 100, "forced": 0,
        })
    }

    fn without(key: &str) -> Value {
        let mut data = full();
        data.as_object_mut().unwrap().remove(key);
        data
    }

    fn decode(data: &Value) -> Result<Pacing, PlayerEventError> {
        match PlayerEvent::decode("pacing", data)? {
            PlayerEvent::Pacing(pacing) => Ok(pacing),
            other => panic!("not pacing: {other:?}"),
        }
    }

    /// The source token is what keeps a late window from another channel
    /// out: without a positive one the event is not read.
    #[test]
    fn pacing_requires_a_positive_source_token() {
        for token in [json!(0), json!(-1), json!(1.5), json!("9"), Value::Null] {
            let mut data = full();
            data["token"] = token;
            assert_eq!(decode(&data), Err(PlayerEventError::NoRenderToken));
        }
    }

    /// The counters are required; the rates the host may not know are not.
    #[test]
    fn pacing_says_which_counter_it_lacks() {
        for key in [
            "hdr",
            "speed",
            "clean",
            "decoded",
            "rendered",
            "gateSkips",
            "forced",
        ] {
            assert_eq!(
                decode(&without(key)),
                Err(PlayerEventError::NoPacing(key)),
                "{key}"
            );
        }
        let mut negative = full();
        negative["decoded"] = json!(-1.0);
        assert_eq!(
            decode(&negative),
            Err(PlayerEventError::NoPacing("decoded"))
        );
        assert_eq!(
            PlayerEventError::NoPacing("forced").to_string(),
            "`pacing` has no `forced`"
        );
        for key in ["fps", "measured", "presented"] {
            assert!(decode(&without(key)).is_ok(), "{key} is optional");
        }
    }

    /// A rate of zero or below is no rate; a type this contract does not
    /// name is `unknown`.
    #[test]
    fn pacing_reads_odd_rates_and_types_conservatively() {
        let mut data = full();
        data["fps"] = json!(0.0);
        data["measured"] = json!(-50.0);
        data["hdr"] = json!("hdr10plus");
        let pacing = decode(&data).unwrap();
        assert_eq!(pacing.fps, None);
        assert_eq!(pacing.measured, None);
        assert_eq!(pacing.hdr, Hdr::Unknown);
        assert_eq!(pacing.uneven_share, None);
        data["unevenShare"] = json!(0.86);
        assert_eq!(decode(&data).unwrap().uneven_share, Some(0.86));
        data["unevenShare"] = json!(1.1);
        assert_eq!(decode(&data).unwrap().uneven_share, None);
        let mut fast = full();
        fast["speed"] = json!(1.05);
        assert!(!decode(&fast).unwrap().clean, "never clean off speed 1.0");
        // Zero presented frames is a count, not a missing one.
        let mut black = full();
        black["presented"] = json!(0.0);
        assert_eq!(decode(&black).unwrap().presented, Some(0.0));
    }
}

#[cfg(test)]
mod render_evidence_tests {
    use super::*;
    #[test]
    fn render_evidence_requires_a_positive_source_token() {
        for (name, event) in [
            ("firstRender", PlayerEvent::FirstRender { token: 9 }),
            ("pictureLost", PlayerEvent::PictureLost { token: 9 }),
        ] {
            let data = json!({ "token": 9 });
            assert_eq!(event.wire(), (name, data.clone()));
            assert_eq!(PlayerEvent::decode(name, &data), Ok(event));
            for data in [
                json!({}),
                json!({ "token": 0 }),
                json!({ "token": -1 }),
                json!({ "token": 1.5 }),
                json!({ "token": "9" }),
            ] {
                assert_eq!(
                    PlayerEvent::decode(name, &data),
                    Err(PlayerEventError::NoRenderToken)
                );
            }
        }
    }

    #[test]
    fn audio_change_maps_to_core_interruption_and_event_errors_format() {
        use iptv_core::interruption::Interruption;
        assert_eq!(
            AudioChange::FocusLoss.interruption(),
            Interruption::FocusLoss
        );
        assert_eq!(
            AudioChange::FocusLossTransient.interruption(),
            Interruption::FocusLossTransient
        );
        assert_eq!(
            AudioChange::FocusGain.interruption(),
            Interruption::FocusGain
        );
        assert_eq!(AudioChange::Noisy.interruption(), Interruption::Noisy);

        let errors = [
            (
                PlayerEventError::UnknownName,
                "not an event of the player contract",
            ),
            (
                PlayerEventError::UnknownState("odd".into()),
                "`state` names no state: odd",
            ),
            (
                PlayerEventError::NoSize {
                    width: "null".into(),
                    height: "1".into(),
                },
                "`size` is not two whole numbers: null×1",
            ),
            (PlayerEventError::NoPosition, "`position` has no `ms`"),
            (
                PlayerEventError::NoRenderToken,
                "player event has no positive source token",
            ),
            (
                PlayerEventError::UnknownAction("skip".into()),
                "`pipAction` names no button: skip",
            ),
            (
                PlayerEventError::UnknownAudio("duck".into()),
                "`audio` names no change: duck",
            ),
            (PlayerEventError::NoPacing("fps"), "`pacing` has no `fps`"),
        ];
        for (err, expected) in errors {
            assert_eq!(err.to_string(), expected);
        }
    }
}
