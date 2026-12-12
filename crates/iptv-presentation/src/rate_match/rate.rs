//! Rates as exact values, the display facts the chooser reads, and the
//! chooser: which display mode a stream's measured rate asks for.

/// A frame rate or a refresh rate, exactly: a whole number of hertz, or
/// one times 1000/1001 (59.94 is 60 × 1000/1001). Kept on a ×1001 scale,
/// so the 1000/1001 pairs are told apart by whole numbers and never by a
/// float's bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Rate {
    /// The rate × 1001: `n × 1001` for `n` Hz, `n × 1000` for
    /// `n × 1000/1001` Hz.
    units: u32,
}

/// How far a reported rate may be from an exact one (Hz).
const TOLERANCE_HZ: f64 = 0.01;

/// The highest whole rate read (a display's 480 Hz).
const MAX_HZ: u32 = 480;

impl Rate {
    /// `hz` Hz.
    pub const fn whole(hz: u32) -> Self {
        Self { units: hz * 1001 }
    }

    /// `hz` × 1000/1001 Hz: `fractional(60)` is 59.94.
    pub const fn fractional(hz: u32) -> Self {
        Self { units: hz * 1000 }
    }

    /// The exact rate within ±0.01 Hz of `hz` (59.94006 is 59.94, 50.0 is
    /// 50); `None` for one that is neither a whole rate nor a 1000/1001 one.
    pub fn from_hz(hz: f64) -> Option<Self> {
        if !hz.is_finite() || hz <= 0.0 || hz > f64::from(MAX_HZ) + 1.0 {
            return None;
        }
        let whole = hz.round();
        let fractional = (hz * 1.001).round();
        let whole_off = (hz - whole).abs();
        let fractional_off = (hz - fractional / 1.001).abs();
        // In range: both rounded values are at most MAX_HZ + 2.
        let (whole, fractional) = (whole as u32, fractional as u32);
        match (whole_off <= TOLERANCE_HZ, fractional_off <= TOLERANCE_HZ) {
            (true, true) if fractional_off < whole_off => Some(Self::fractional(fractional)),
            (true, _) if whole > 0 => Some(Self::whole(whole)),
            (false, true) if fractional > 0 => Some(Self::fractional(fractional)),
            _ => None,
        }
    }

    /// The rate in hertz.
    pub fn hz(self) -> f64 {
        f64::from(self.units) / 1001.0
    }

    /// Whether it is a 1000/1001 rate (59.94, 29.97, 23.976).
    pub fn is_fractional(self) -> bool {
        !self.units.is_multiple_of(1001)
    }

    /// Whether `other` is this rate or a whole multiple of it, in the same
    /// 1000/1001 family: 59.94 of 29.97, 50 of 25, never 60 of 29.97.
    pub fn divides(self, other: Rate) -> bool {
        other.units.is_multiple_of(self.units)
    }

    /// The 1000/1001 neighbour: 60 for 59.94, 59.94 for 60.
    pub fn neighbour(self) -> Self {
        if self.is_fractional() {
            Self::whole(self.units / 1000)
        } else {
            Self::fractional(self.units / 1001)
        }
    }

    /// The rate × 1001, for a stored key.
    pub fn units(self) -> u32 {
        self.units
    }

    /// The rate whose ×1001 value is `units`, if it is an exact one.
    pub fn from_units(units: u32) -> Option<Self> {
        let rate = Self { units };
        (units > 0
            && (units.is_multiple_of(1001) || units.is_multiple_of(1000))
            && units <= Self::whole(MAX_HZ + 2).units)
            .then_some(rate)
    }
}

/// An HDR type: of the stream (from the player) or one a display mode
/// supports (from the display, Android 14+). `Unknown` is a stream's only:
/// a 10-bit or Dolby Vision codec without transfer information.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hdr {
    Sdr,
    Hdr10,
    Hdr10Plus,
    Hlg,
    DolbyVision,
    Unknown,
}

/// How the display reaches the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Connection {
    /// A built-in panel, or a sink on the device's own port.
    Direct,
    /// Behind a receiver or a switch.
    Indirect,
    #[default]
    Unknown,
}

/// The system's "match content frame rate" preference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Preference {
    Never,
    Seamless,
    Always,
    #[default]
    Unknown,
    /// The platform has none (Android before 12).
    Unsupported,
}

impl Preference {
    /// Whether Patina's own setting may switch the display (consent).
    /// Only Never refuses: Seamless only is the untouched default, which
    /// no HDMI TV can satisfy (owner decision, plan 5.5).
    pub fn allows(self) -> bool {
        self != Self::Never
    }
}

/// One mode of the display.
#[derive(Clone, Debug, PartialEq)]
pub struct Mode {
    /// The platform's id: valid while the app runs, never stored.
    pub id: u32,
    pub width: u32,
    pub height: u32,
    pub hz: f64,
    /// The HDR types it supports; `None` where the platform does not say
    /// (before Android 14).
    pub hdr: Option<Vec<Hdr>>,
}

impl Mode {
    /// Its exact rate, if it has one.
    pub fn rate(&self) -> Option<Rate> {
        Rate::from_hz(self.hz)
    }

    /// Its size and rate: what a remembered mode is keyed by.
    pub fn key(&self) -> Option<ModeKey> {
        Some(ModeKey {
            width: self.width,
            height: self.height,
            rate: self.rate()?,
        })
    }

    /// Whether it shows a stream of type `hdr`: any mode shows SDR; an
    /// HDR stream needs a mode that names its type.
    pub fn shows(&self, hdr: Hdr) -> bool {
        match hdr {
            Hdr::Sdr => true,
            Hdr::Unknown => false,
            _ => self.hdr.as_ref().is_some_and(|types| types.contains(&hdr)),
        }
    }
}

/// A mode by what it is (size and rate), not by its id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModeKey {
    pub width: u32,
    pub height: u32,
    pub rate: Rate,
}

/// One mode of a display's setup, as remembered modes are tied to it: its
/// size and rate, and the HDR types it supports (`None` where the platform
/// does not say). A mode that gains or loses an HDR type (the TV's HDMI
/// mode changed, Dolby Vision switched on or off) is another setup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SetupMode {
    pub key: ModeKey,
    pub hdr: Option<u8>,
}

impl SetupMode {
    /// `types` as a set of bits, one per HDR type a mode can show.
    pub fn hdr_bits(types: &[Hdr]) -> u8 {
        types.iter().fold(0, |bits, t| {
            bits | match t {
                Hdr::Hdr10 => 1,
                Hdr::Hdr10Plus => 2,
                Hdr::Hlg => 4,
                Hdr::DolbyVision => 8,
                Hdr::Sdr | Hdr::Unknown => 0,
            }
        })
    }
}

/// The display the window is on, as the host reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    /// The sink's identity from its product info (Android 12+).
    pub identity: Option<String>,
    pub connection: Connection,
    pub active: Mode,
    pub modes: Vec<Mode>,
    pub preference: Preference,
}

impl Display {
    /// The mode with `id`, if the display has it.
    pub fn mode(&self, id: u32) -> Option<&Mode> {
        self.modes.iter().find(|m| m.id == id)
    }

    /// What identifies the display's setup for remembered modes: its
    /// identity and the modes it supports, with their HDR types. A change
    /// of either is a new setup (another TV, a receiver in between, new
    /// HDMI settings).
    pub(super) fn setup(&self) -> (Option<String>, Vec<SetupMode>) {
        let mut modes: Vec<_> = self
            .modes
            .iter()
            .filter_map(|m| {
                Some(SetupMode {
                    key: m.key()?,
                    hdr: m.hdr.as_deref().map(SetupMode::hdr_bits),
                })
            })
            .collect();
        modes.sort_unstable();
        modes.dedup();
        (self.identity.clone(), modes)
    }

    /// Whether remembered modes may outlive the app: only for a display
    /// that identifies itself and is connected directly. Behind a
    /// receiver, or when the connection is unknown, the remembered sink
    /// may not be the one showing the picture.
    pub fn lasting(&self) -> bool {
        self.identity.is_some() && self.connection == Connection::Direct
    }
}

/// Preserve film and high frame rates. Prefer doubled output for
/// 25, 29.97 and 30 fps broadcasts.
pub fn target(stream: Rate) -> Option<Rate> {
    const SAME: [Rate; 5] = [
        Rate::fractional(24),
        Rate::whole(24),
        Rate::whole(50),
        Rate::fractional(60),
        Rate::whole(60),
    ];
    const DOUBLE: [Rate; 3] = [Rate::whole(25), Rate::fractional(30), Rate::whole(30)];
    if SAME.contains(&stream) {
        Some(stream)
    } else if DOUBLE.contains(&stream) {
        Some(Rate {
            units: stream.units * 2,
        })
    } else {
        None
    }
}

/// What the chooser decided for a stream on a display.
#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    /// The active mode shows every frame already (its rate is the
    /// stream's or a whole multiple of it), or is the best the display
    /// has.
    Stay,
    /// Switch to `mode`. `near` means a multiple of the 1000/1001 neighbour of the
    /// target (no exact mode exists): one frame in about 1000 is repeated
    /// or dropped.
    Switch {
        mode: Mode,
        target: Rate,
        near: bool,
    },
    /// No switch for this stream.
    No(Why),
}

/// Why the chooser asks for no switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The rate has no target.
    NoTarget,
    /// The stream's HDR type is unknown, or it is HDR and the display does
    /// not say which types its modes show.
    Hdr,
    /// The display has no mode of the target's rate (nor its neighbour's)
    /// at the active size, or none it may use.
    NoMode,
}

/// The physical size a mode falls back to where the active size has none
/// that qualifies.
const FALLBACK: (u32, u32) = (1920, 1080);

/// The mode a stream measured at `stream`, with HDR type `hdr` and a
/// picture `height` lines tall (where known), asks for on `display`, among
/// the modes `usable` allows, including the active mode itself.
///
/// A candidate has a suitable rate, shows the stream's HDR type, and
/// supports every HDR type the active mode supports: a TV can report a
/// switch to a mode that lacks one (a 4K 59.94 without Dolby Vision while
/// Dolby Vision is on) as applied and keep its output where it was (owner
/// decision, Phase 0c). It has the active mode's physical size; where no
/// mode of that size qualifies, a 1920×1080 one does, for a picture of at
/// most 1080 lines. The target and its multiples give even frame holds
/// and win over the 1000/1001 neighbour.
pub fn choose(
    stream: Rate,
    hdr: Hdr,
    height: Option<u32>,
    display: &Display,
    usable: impl Fn(&Mode) -> bool,
) -> Choice {
    choose_preferred(stream, hdr, height, display, None, usable, |_| false)
}

/// A viewer-confirmed mode can win over an untried one only within
/// the same cadence class and subject to the same size and HDR checks.
pub(super) fn choose_preferred(
    stream: Rate,
    hdr: Hdr,
    height: Option<u32>,
    display: &Display,
    original: Option<&Mode>,
    usable: impl Fn(&Mode) -> bool,
    kept: impl Fn(ModeKey) -> bool,
) -> Choice {
    let Some(target) = target(stream) else {
        return Choice::No(Why::NoTarget);
    };
    if hdr == Hdr::Unknown {
        return Choice::No(Why::Hdr);
    }
    // The active mode's HDR types are its entry's among the modes.
    let active = display.mode(display.active.id).unwrap_or(&display.active);
    if active.rate().is_some_and(|rate| stream.divides(rate)) && active.shows(hdr) && usable(active)
    {
        return Choice::Stay;
    }
    let keeps = |mode: &Mode| match &active.hdr {
        None => true,
        Some(types) => types
            .iter()
            .all(|t| mode.hdr.as_ref().is_some_and(|h| h.contains(t))),
    };
    // A temporary HD hold should not hide 4K modes on the next channel.
    let baseline = original.and_then(|m| display.mode(m.id)).unwrap_or(active);
    let size = (baseline.width, baseline.height);
    let may_fall_back = size != FALLBACK && height.is_some_and(|h| h > 0 && h <= FALLBACK.1);
    let found = display
        .modes
        .iter()
        .filter_map(|mode| {
            let key = mode.key()?;
            let resize = (key.width, key.height) != size;
            if resize && !(may_fall_back && (key.width, key.height) == FALLBACK) {
                return None;
            }
            let near = !target.divides(key.rate);
            if near && !target.neighbour().divides(key.rate) {
                return None;
            }
            if !mode.shows(hdr) || !keeps(mode) || !usable(mode) {
                return None;
            }
            Some(((near, !kept(key), resize, key.rate), mode))
        })
        .min_by_key(|(rank, _)| *rank);
    let Some(((near, ..), mode)) = found else {
        if hdr != Hdr::Sdr && display.modes.iter().all(|m| m.hdr.is_none()) {
            return Choice::No(Why::Hdr);
        }
        return Choice::No(Why::NoMode);
    };
    if mode.id == active.id
        || (near
            && active
                .rate()
                .is_some_and(|hz| target.neighbour().divides(hz))
            && active.shows(hdr)
            && usable(active))
    {
        return Choice::Stay;
    }
    Choice::Switch {
        mode: mode.clone(),
        target,
        near,
    }
}
