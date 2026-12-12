//! X11 RandR. Change only the active output's scan rate. Both requests
//! use the server's timestamps so a concurrent configuration wins.
use x11rb::connection::Connection;
use x11rb::protocol::randr::{self, ConnectionExt as _, ModeFlag, ModeInfo, SetConfig};
use x11rb::protocol::xproto::ConnectionExt as _;

use super::super::refresh::select;

#[derive(Clone, Copy, PartialEq)]
struct Mode {
    id: randr::Mode,
    size: (u16, u16),
    hz: f64,
}

impl Mode {
    fn read(mode: &ModeInfo) -> Option<Self> {
        let unsupported = ModeFlag::INTERLACE
            | ModeFlag::DOUBLE_SCAN
            | ModeFlag::DOUBLE_CLOCK
            | ModeFlag::HALVE_CLOCK;
        if u32::from(mode.mode_flags & unsupported) != 0
            || mode.width == 0
            || mode.height == 0
            || mode.dot_clock == 0
            || mode.htotal == 0
            || mode.vtotal == 0
        {
            return None;
        }
        Some(Self {
            id: mode.id,
            size: (mode.width, mode.height),
            hz: f64::from(mode.dot_clock) / (f64::from(mode.htotal) * f64::from(mode.vtotal)),
        })
    }
}

pub(in crate::mpv) struct Saved {
    connector: String,
    output: randr::Output,
    crtc: randr::Crtc,
    original: Mode,
    applied: Mode,
}

struct Monitor {
    output: randr::Output,
    crtc: randr::Crtc,
    config: randr::GetCrtcInfoReply,
    timestamp: u32,
    config_timestamp: u32,
    modes: Vec<Mode>,
}

impl Monitor {
    fn read(conn: &impl Connection, screen: usize, connector: &str) -> Option<Self> {
        if connector.is_empty()
            || connector.starts_with("XWAYLAND")
            || conn
                .query_extension(b"XWAYLAND")
                .ok()?
                .reply()
                .ok()?
                .present
        {
            return None;
        }
        let root = conn.setup().roots.get(screen)?.root;
        let resources = conn
            .randr_get_screen_resources_current(root)
            .ok()?
            .reply()
            .ok()?;
        let stamp = resources.config_timestamp;
        for output in resources.outputs {
            let info = conn
                .randr_get_output_info(output, stamp)
                .ok()?
                .reply()
                .ok()?;
            if info.status != SetConfig::SUCCESS || info.name != connector.as_bytes() {
                continue;
            }
            if info.connection != randr::Connection::CONNECTED || info.crtc == 0 {
                return None;
            }
            let read_crtc = |id| {
                let config = conn.randr_get_crtc_info(id, stamp).ok()?.reply().ok()?;
                (config.status == SetConfig::SUCCESS).then_some(config)
            };
            let config = read_crtc(info.crtc)?;
            // Mirroring can share a CRTC or place two active CRTCs at the same origin.
            if config.outputs != [output] {
                return None;
            }
            for id in resources.crtcs.into_iter().filter(|&id| id != info.crtc) {
                let other = read_crtc(id)?;
                if other.mode != 0 && (other.x, other.y) == (config.x, config.y) {
                    return None;
                }
            }
            let modes = resources
                .modes
                .iter()
                .filter(|m| info.modes.contains(&m.id))
                .filter_map(Mode::read)
                .collect();
            return Some(Self {
                output,
                crtc: info.crtc,
                config,
                timestamp: resources.timestamp,
                config_timestamp: stamp,
                modes,
            });
        }
        None
    }

    fn plan(&self, connector: &str, fps: f64) -> Option<Saved> {
        let original = *self.modes.iter().find(|m| m.id == self.config.mode)?;
        let mut choices = self.modes.iter().filter(|m| m.size == original.size);
        let hz = select(fps, original.hz, choices.clone().map(|m| m.hz))?;
        let applied = *choices.find(|m| m.hz == hz)?;
        Some(Saved {
            connector: connector.to_owned(),
            output: self.output,
            crtc: self.crtc,
            original,
            applied,
        })
    }

    fn can_restore(&self, saved: &Saved) -> bool {
        self.output == saved.output
            && self.crtc == saved.crtc
            && self.config.mode == saved.applied.id
            && self.modes.contains(&saved.applied)
            && self.modes.contains(&saved.original)
    }

    fn switch(&self, conn: &impl Connection, target: Mode) -> Option<()> {
        let reply = conn
            .randr_set_crtc_config(
                self.crtc,
                self.timestamp,
                self.config_timestamp,
                self.config.x,
                self.config.y,
                target.id,
                self.config.rotation,
                &self.config.outputs,
            )
            .ok()?
            .reply()
            .ok()?;
        (reply.status == SetConfig::SUCCESS).then_some(())
    }
}

impl Saved {
    pub(super) fn hz(&self) -> f64 {
        self.applied.hz
    }
}

pub(super) fn apply(
    connector: &str,
    fps: f64,
    current_request: &dyn Fn() -> bool,
) -> Option<Saved> {
    let (conn, screen) = x11rb::connect(None).ok()?;
    let monitor = Monitor::read(&conn, screen, connector)?;
    let saved = monitor.plan(connector, fps)?;
    if !current_request() {
        return None;
    }
    monitor.switch(&conn, saved.applied)?;
    Some(saved)
}

pub(super) fn restore(saved: Saved) -> bool {
    let Ok((conn, screen)) = x11rb::connect(None) else {
        return false;
    };
    Monitor::read(&conn, screen, &saved.connector).is_some_and(|monitor| {
        monitor.can_restore(&saved) && monitor.switch(&conn, saved.original).is_some()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor() -> Monitor {
        Monitor {
            output: 1,
            crtc: 2,
            config: randr::GetCrtcInfoReply {
                mode: 3,
                ..Default::default()
            },
            timestamp: 1,
            config_timestamp: 2,
            modes: vec![
                Mode {
                    id: 3,
                    size: (1920, 1080),
                    hz: 59.94,
                },
                Mode {
                    id: 4,
                    size: (3840, 2160),
                    hz: 50.0,
                },
                Mode {
                    id: 5,
                    size: (1920, 1080),
                    hz: 50.0,
                },
            ],
        }
    }

    #[test]
    fn filters_unsupported_timings_and_preserves_fractional_rates() {
        let mut info = ModeInfo {
            width: 1920,
            height: 1080,
            dot_clock: 148_352_000,
            htotal: 2200,
            vtotal: 1125,
            ..Default::default()
        };
        assert!((Mode::read(&info).unwrap().hz - 59.94).abs() < 0.001);
        info.mode_flags = ModeFlag::INTERLACE | ModeFlag::HSYNC_POSITIVE;
        assert!(Mode::read(&info).is_none());
        assert!(Mode::read(&ModeInfo::default()).is_none());
    }

    #[test]
    fn keeps_resolution_and_requires_exact_applied_mode_for_restore() {
        let mut monitor = monitor();
        let saved = monitor.plan("DP-1", 50.0).unwrap();
        assert_eq!(saved.applied.id, 5);
        assert!(!monitor.can_restore(&saved));
        monitor.config.mode = 5;
        assert!(monitor.can_restore(&saved));
        monitor.output = 8;
        assert!(!monitor.can_restore(&saved));
        monitor.output = 1;
        monitor.modes.pop();
        assert!(!monitor.can_restore(&saved));
        monitor.config.mode = 3;
        assert!(monitor.plan("DP-1", 50.0).is_none());
    }
}
