//! Cancelable tuning and inactivity policy for browsing live channels.
//! Callers supply a monotonic clock; stale timer callbacks are harmless.
use iptv_core::capabilities::{FormFactor, Host};
use iptv_settings::{Settings, Target as SettingsTarget, keys};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    Guide,
    Overlay,
    List,
    Player,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub channel: iptv_core::live::ChannelTarget,
    /// The displayed library, which can span several sources.
    pub source: Option<i64>,
    pub surface: Surface,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    pub autoplay: bool,
    pub delay_ms: u64,
    pub fullscreen_ms: u64,
    pub stay: bool,
}

/// Guide autoplay and its delay are offered while the host has keys.
/// TV and desktop always have keys, even without a connected input report.
pub fn autoplay_supported(host: Host) -> bool {
    crate::capabilities::keys(host).is_some()
}

/// Explicit Guide and Sports choices still wait when autoplay is unavailable.
pub fn switch_delay_ms(settings: &Settings) -> u64 {
    settings
        .duration_ms(keys::SWITCH_DELAY, &SettingsTarget::Global)
        .max(0) as u64
}

impl Policy {
    /// Base policy before the window applies holds and catalog restrictions.
    /// Window size can change the surface, but never the host's form factor.
    pub fn for_surface(settings: &Settings, host: Host, surface: Option<Surface>) -> Self {
        let at = &SettingsTarget::Global;
        let player = surface == Some(Surface::Player);
        Self {
            autoplay: !player && settings.bool(keys::AUTOPLAY, at) && autoplay_supported(host),
            delay_ms: switch_delay_ms(settings),
            fullscreen_ms: if !player && host.form_factor == FormFactor::Tv {
                settings.duration_ms(keys::FULLSCREEN_TIMEOUT, at).max(0) as u64
            } else {
                0
            },
            // A first choice tunes the preview. Choosing the playing channel
            // again promotes it. Overlay and List follow the stored choice.
            stay: matches!(surface, Some(Surface::Guide | Surface::Player))
                || (matches!(host.form_factor, FormFactor::Desktop | FormFactor::Tv)
                    && settings.choice(keys::GUIDE_AFTER_CHOOSING, at) == "stay"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Tune {
        target: Target,
        fullscreen: bool,
        chosen: bool,
    },
    Fullscreen,
}

/// A tune waiting for the switch delay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pending {
    at: u64,
    fullscreen: bool,
    /// The viewer chose it (OK, a tap), rather than autoplay starting it.
    chosen: bool,
}

/// A timeline pan's hold on the channel it started from: the pan moves the
/// guide's focus along the row, off the program on air, without leaving
/// the channel, so browse playback keeps its target. It holds while the
/// focus stays where the pan left it, on the same channel (by identity)
/// and list; any other move of the focus (keys, a tap, another list, a
/// zap) ends it, and returning there later does not bring it back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanAnchor {
    /// The channel's identity (its key).
    pub channel: String,
    group: usize,
    row: usize,
    cursor: i32,
}

impl PanAnchor {
    /// A pan starts on `channel`'s program on air, the focus at `focus`.
    pub fn new(channel: String, focus: &crate::guide::Focus) -> Self {
        PanAnchor {
            channel,
            group: focus.group,
            row: focus.channel,
            cursor: focus.cursor,
        }
    }

    /// The pan moved the focus along the row to `focus`.
    pub fn panned(&mut self, focus: &crate::guide::Focus) {
        self.cursor = focus.cursor;
    }

    /// Whether it still holds with the focus at `focus` on `channel`.
    pub fn holds(&self, channel: &str, focus: &crate::guide::Focus) -> bool {
        self.channel == channel
            && self.group == focus.group
            && self.row == focus.channel
            && self.cursor == focus.cursor
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrowsePlayback {
    target: Option<Target>,
    policy: Policy,
    pending: Option<Pending>,
    fullscreen_at: Option<u64>,
}
impl BrowsePlayback {
    /// A different identity/surface/policy cancels every previous request.
    /// An ineligible surface (menus, future/past cells, fullscreen) cancels too.
    pub fn focus(&mut self, target: Option<Target>, policy: Policy, now: u64) {
        if self.target == target && self.policy == policy {
            return;
        }
        self.target = target;
        self.policy = policy;
        self.pending = None;
        self.fullscreen_at = None;
        if self.target.is_some() && policy.autoplay {
            self.pending = Some(Pending {
                at: now.saturating_add(policy.delay_ms),
                fullscreen: false,
                chosen: false,
            });
        }
    }
    /// Explicit OK still debounces rapid choices. Replacing it never tunes
    /// the earlier channel, and automatic preview never closes the browser.
    pub fn select(&mut self, now: u64) {
        if self.target.is_some() {
            self.pending = Some(Pending {
                at: now.saturating_add(self.policy.delay_ms),
                fullscreen: !self.policy.stay,
                chosen: true,
            });
            self.fullscreen_at = None;
        }
    }
    /// A touch or mouse drag crossed the drag threshold (scrolling the
    /// channels or panning the timeline): a preview autoplay was waiting
    /// to start is canceled, and stays canceled until the focus moves to
    /// another target. A choice the viewer made (a tap, OK) still plays
    /// after its switch delay: scrolling never tunes, nor un-chooses.
    pub fn dragged(&mut self) {
        if self.pending.is_some_and(|p| !p.chosen) {
            self.pending = None;
        }
    }
    pub fn activity(&mut self, now: u64) {
        if self.fullscreen_at.is_some() {
            self.arm_fullscreen(now);
        }
    }
    fn arm_fullscreen(&mut self, now: u64) {
        self.fullscreen_at = (self.policy.fullscreen_ms > 0 && self.target.is_some())
            .then(|| now.saturating_add(self.policy.fullscreen_ms));
    }
    /// The visible preview has this identity (also handles an already tuned
    /// channel). Merely focusing a different channel does not start its timer.
    pub fn playing(&mut self, key: &str, now: u64) {
        if self.target.as_ref().is_some_and(|t| t.channel.key == key)
            && self.fullscreen_at.is_none()
        {
            self.arm_fullscreen(now);
        }
    }
    /// A fullscreen inactivity deadline alone does not own a channel switch.
    pub fn tune_pending(&self) -> bool {
        self.pending.is_some()
    }
    pub fn deadline(&self) -> Option<u64> {
        self.pending
            .map(|p| p.at)
            .into_iter()
            .chain(self.fullscreen_at)
            .min()
    }
    pub fn tick(&mut self, now: u64) -> Option<Effect> {
        if let Some(Pending {
            at,
            fullscreen,
            chosen,
        }) = self.pending
            && now >= at
        {
            self.pending = None;
            if fullscreen {
                self.fullscreen_at = None;
            }
            return self.target.clone().map(|target| Effect::Tune {
                target,
                fullscreen,
                chosen,
            });
        }
        if self.fullscreen_at.is_some_and(|at| now >= at) {
            self.fullscreen_at = None;
            return Some(Effect::Fullscreen);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iptv_core::capabilities::{Input, Platform};
    use iptv_settings::Value;

    #[test]
    fn handheld_autoplay_and_the_offer_follow_connected_keys() {
        let mut settings = Settings::new();
        settings.set("guide.autoplay", Value::Bool(true)).unwrap();
        for form_factor in [FormFactor::Phone, FormFactor::Tablet] {
            for (keyboard, dpad, supported) in [
                (false, false, false),
                (true, false, true),
                (false, true, true),
                (true, true, true),
            ] {
                let host = Host {
                    form_factor,
                    input: Input { keyboard, dpad },
                    ..Host::of(Platform::Android)
                };
                assert_eq!(autoplay_supported(host), supported, "{host:?}");
                let policy = Policy::for_surface(&settings, host, Some(Surface::Guide));
                assert_eq!(policy.autoplay, supported, "{host:?}");
                assert_eq!(policy.delay_ms, 500);
            }
        }
    }

    #[test]
    fn surface_and_device_determine_preview_timeout_and_stay() {
        let mut settings = Settings::new();
        settings.set("guide.autoplay", Value::Bool(true)).unwrap();
        settings.set("guide.switch_delay", Value::ms(750)).unwrap();
        settings
            .set("guide.fullscreen_timeout", Value::secs(5))
            .unwrap();
        settings
            .set("guide.after_choosing", Value::choice("stay"))
            .unwrap();
        let mut off = Settings::new();
        off.set("guide.switch_delay", Value::ms(0)).unwrap();
        for (form_factor, keyboard, stays, timeout) in [
            (FormFactor::Phone, true, false, 0),
            (FormFactor::Tablet, true, false, 0),
            (FormFactor::Desktop, false, true, 0),
            (FormFactor::Tv, false, true, 5000),
        ] {
            let host = Host {
                form_factor,
                input: Input {
                    keyboard,
                    dpad: false,
                },
                ..Host::of(Platform::Android)
            };
            for surface in [
                None,
                Some(Surface::Guide),
                Some(Surface::Overlay),
                Some(Surface::List),
                Some(Surface::Player),
            ] {
                let player = surface == Some(Surface::Player);
                let preview = surface == Some(Surface::Guide);
                assert_eq!(
                    Policy::for_surface(&settings, host, surface),
                    Policy {
                        autoplay: !player,
                        delay_ms: 750,
                        fullscreen_ms: if player { 0 } else { timeout },
                        stay: stays || player || preview,
                    },
                    "{form_factor:?} {surface:?}"
                );
                assert_eq!(
                    Policy::for_surface(&off, host, surface),
                    Policy {
                        stay: player || preview,
                        ..Policy::default()
                    },
                    "{form_factor:?} {surface:?}"
                );
            }
        }
    }

    fn target(key: &str) -> Option<Target> {
        Some(Target {
            channel: iptv_core::live::ChannelTarget {
                key: key.into(),
                identity: None,
            },
            source: None,
            surface: Surface::Guide,
        })
    }
    fn policy() -> Policy {
        Policy {
            autoplay: true,
            delay_ms: 500,
            fullscreen_ms: 2_000,
            stay: true,
        }
    }
    #[test]
    fn rapid_navigation_and_surface_exit_cancel_pending_tunes() {
        let mut b = BrowsePlayback::default();
        b.focus(target("a"), policy(), 0);
        b.focus(target("b"), policy(), 450);
        assert_eq!(b.tick(500), None);
        assert_eq!(
            b.tick(950),
            Some(Effect::Tune {
                target: target("b").unwrap(),
                fullscreen: false,
                chosen: false
            })
        );
        b.focus(target("c"), policy(), 1000);
        b.focus(None, policy(), 1200);
        assert_eq!(b.tick(10000), None);
    }
    #[test]
    fn input_rearms_timeout_but_not_tuning_and_zero_disables_timeout() {
        let mut b = BrowsePlayback::default();
        b.focus(target("a"), policy(), 0);
        b.activity(400);
        assert!(matches!(
            b.tick(500),
            Some(Effect::Tune {
                fullscreen: false,
                ..
            })
        ));
        assert_eq!(b.deadline(), None);
        b.playing("a", 500);
        b.activity(2400);
        assert_eq!(b.tick(2500), None);
        assert_eq!(b.tick(4400), Some(Effect::Fullscreen));
        assert_eq!(b.tick(5000), None);
        b.focus(
            target("b"),
            Policy {
                fullscreen_ms: 0,
                ..policy()
            },
            5000,
        );
        b.tick(5500);
        assert_eq!(b.deadline(), None);
    }
    #[test]
    fn explicit_selection_respects_stay_and_cancels_older_requests() {
        for stay in [true, false] {
            let p = Policy {
                autoplay: false,
                stay,
                ..policy()
            };
            let mut b = BrowsePlayback::default();
            b.focus(target("a"), p, 0);
            assert_eq!(b.tick(1000), None);
            b.select(1000);
            b.focus(target("b"), p, 1200);
            assert_eq!(b.tick(1500), None);
            b.select(1600);
            assert!(
                matches!(b.tick(2100), Some(Effect::Tune { fullscreen, .. }) if fullscreen == !stay)
            );
        }
    }
    #[test]
    fn policy_change_cancels_and_already_playing_preview_can_time_out() {
        let mut b = BrowsePlayback::default();
        b.focus(target("a"), policy(), 0);
        let p = Policy {
            autoplay: false,
            delay_ms: 0,
            ..policy()
        };
        b.focus(target("a"), p, 200);
        assert_eq!(b.tick(500), None);
        b.playing("other", 600);
        assert_eq!(b.deadline(), None);
        b.playing("a", 600);
        b.playing("a", 700);
        assert_eq!(b.deadline(), Some(2600));
        b.focus(None, p, 900);
        assert_eq!(b.tick(3000), None);
    }
    #[test]
    fn a_pan_anchor_holds_only_where_the_pan_left_the_focus() {
        let mut focus = crate::guide::Focus::at(0);
        focus.channel = 3;
        let mut anchor = PanAnchor::new("ch".into(), &focus);
        assert!(anchor.holds("ch", &focus));
        // The pan moves the cursor along the row: the anchor follows.
        focus.cursor += 90;
        assert!(!anchor.holds("ch", &focus));
        anchor.panned(&focus);
        assert!(anchor.holds("ch", &focus));
        // The clock moving on changes nothing it holds by.
        focus.now += 5;
        assert!(anchor.holds("ch", &focus));
        // Another channel at the same row (another list), another row,
        // another list, another minute.
        assert!(!anchor.holds("other", &focus));
        let mut other = focus;
        other.channel = 4;
        assert!(!anchor.holds("ch", &other));
        let mut other = focus;
        other.group += 1;
        assert!(!anchor.holds("ch", &other));
        let mut other = focus;
        other.cursor += 30;
        assert!(!anchor.holds("ch", &other));
    }

    #[test]
    fn a_drag_cancels_a_waiting_preview_but_not_a_choice() {
        let mut b = BrowsePlayback::default();
        b.focus(target("a"), policy(), 0);
        b.dragged();
        assert_eq!(b.tick(10_000), None, "the preview never starts");
        // The same focus after the drag does not re-arm it.
        b.focus(target("a"), policy(), 10_000);
        assert_eq!(b.tick(20_000), None);
        // Another target is a new focus: autoplay applies again.
        b.focus(target("b"), policy(), 20_000);
        assert!(matches!(b.tick(20_500), Some(Effect::Tune { .. })));

        // A tap's choice waits its delay through a drag and plays.
        let p = Policy {
            autoplay: false,
            stay: false,
            ..policy()
        };
        let mut b = BrowsePlayback::default();
        b.focus(target("a"), p, 0);
        b.select(0);
        b.dragged();
        assert_eq!(
            b.tick(500),
            Some(Effect::Tune {
                target: target("a").unwrap(),
                fullscreen: true,
                chosen: true
            })
        );
        // A drag with nothing waiting changes nothing.
        b.dragged();
        assert_eq!(b.tick(10_000), None);
    }
}
