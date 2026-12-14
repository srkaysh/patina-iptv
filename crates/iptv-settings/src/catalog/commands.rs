//! Commands: entries of the settings tree that act instead of storing a
//! value (back up, clear, restore defaults). They share the key and label
//! space with settings but are never persisted.

use super::key;
use crate::schema::Section;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command {
    pub key: &'static str,
    pub section: Section,
    pub subsection: Option<&'static str>,
    /// Ask before running; the confirmation states the consequence.
    pub confirm: bool,
    pub requires_restart: bool,
    /// Settings the command resets to their defaults when it runs.
    pub resets: &'static [&'static str],
    pub summary: &'static str,
}

impl Command {
    const fn new(
        section: Section,
        subsection: &'static str,
        key: &'static str,
        summary: &'static str,
    ) -> Command {
        Command {
            key,
            section,
            subsection: if subsection.is_empty() {
                None
            } else {
                Some(subsection)
            },
            confirm: false,
            requires_restart: false,
            resets: &[],
            summary,
        }
    }

    const fn confirm(mut self) -> Command {
        self.confirm = true;
        self
    }

    const fn restart(mut self) -> Command {
        self.requires_restart = true;
        self
    }

    const fn resets(mut self, keys: &'static [&'static str]) -> Command {
        self.resets = keys;
        self
    }

    pub fn label_key(&self) -> String {
        format!("settings.{}", self.key)
    }

    pub fn help_key(&self) -> String {
        format!("settings.{}.help", self.key)
    }
}

use Section as S;

pub static COMMANDS: &[Command] = &[
    Command::new(
        S::Sports,
        "",
        "sports.mappings",
        key("Choose preferred and fallback channels or groups for sports, leagues and teams."),
    ),
    Command::new(
        S::Vpn,
        "",
        "general.vpn",
        key("Route only Patina traffic through your VPN on this device."),
    ),
    Command::new(
        S::Vpn,
        "",
        "vpn.server",
        key("Choose a server from your saved VPN subscription."),
    ),
    Command::new(
        S::Vpn,
        "",
        "vpn.update_servers",
        key("Fetch the latest server list from your saved subscription link."),
    ),
    Command::new(
        S::Vpn,
        "",
        "vpn.dns",
        key("DNS server used inside the VPN tunnel."),
    ),
    Command::new(
        S::Vpn,
        "",
        "vpn.setup_phone",
        key("Scan a QR code with your phone to send a VPN link or config file over local Wi-Fi."),
    ),
    Command::new(
        S::Vpn,
        "",
        "vpn.scan_qr",
        key("Scan a WireGuard, server, or subscription QR code with your camera."),
    ),
    Command::new(
        S::Vpn,
        "",
        "vpn.paste",
        key("Import a copied VPN subscription link, server link, or WireGuard config."),
    ),
    Command::new(
        S::Vpn,
        "",
        "vpn.enter_link",
        key("Type or paste an HTTPS VPN subscription link or server link."),
    ),
    Command::new(
        S::Vpn,
        "",
        "vpn.import_file",
        key("Choose a WireGuard .conf, Clash YAML, or sing-box JSON file."),
    ),
    Command::new(
        S::Vpn,
        "",
        "vpn.device_transfer",
        key("Bring a VPN profile from another Patina device over encrypted sync."),
    ),
    Command::new(
        S::Vpn,
        "",
        "vpn.remove",
        key("Turn off VPN protection and delete the saved profile from this device."),
    )
    .confirm(),
    Command::new(
        S::General,
        "privacy",
        "general.backup",
        key(
            "Write playlists with their logins, settings and history to an unencrypted backup file.",
        ),
    ),
    Command::new(
        S::General,
        "privacy",
        "general.restore",
        key("Replace all data from a Patina backup or add playlists from TiviMate."),
    )
    .confirm()
    .restart(),
    Command::new(
        S::General,
        "",
        "general.reset_watch_time",
        key("Forget per-channel viewing time."),
    )
    .confirm(),
    Command::new(
        S::General,
        "",
        "general.restart",
        key("Restart the app now."),
    )
    .confirm(),
    Command::new(
        S::General,
        "privacy",
        "general.send_logs",
        key("Send a diagnostic log, redacted of credentials."),
    )
    .confirm(),
    Command::new(
        S::About,
        "",
        "general.check_updates",
        key("Look for a newer version now."),
    ),
    Command::new(
        S::General,
        "",
        "general.about",
        key("Version, licenses and policies."),
    ),
    Command::new(
        S::About,
        "",
        "about.privacy_policy",
        key("Open the privacy policy in your browser."),
    ),
    Command::new(
        S::Playlists,
        "",
        "playlists.manage",
        key(
            "Open the playlists screen: add, choose, refresh, rename, change the guide address, delete.",
        ),
    ),
    Command::new(
        S::Playlists,
        "",
        "playlists.show_all",
        key("Show all playlists"),
    ),
    Command::new(
        S::Playlists,
        "",
        "playlists.add",
        key("Open the add-playlist wizard."),
    ),
    Command::new(
        S::Playlists,
        "",
        "playlists.share_library",
        key(
            "Copy playlists, favorites and watch history from this device to another one running Patina.",
        ),
    ),
    Command::new(
        S::Playlists,
        "",
        "playlists.import_library",
        key("Copy playlists, favorites and watch history from another device running Patina."),
    ),
    Command::new(
        S::Playlists,
        "",
        "playlists.reorder",
        key("Arrange playlists by hand."),
    ),
    Command::new(
        S::Playlists,
        "updates",
        "playlists.update_all",
        key("Refresh every playlist now."),
    ),
    Command::new(
        S::Channels,
        "",
        "channels.manage_groups",
        key("Show, hide, rename and arrange groups."),
    ),
    Command::new(
        S::Epg,
        "",
        "epg.add_source",
        key("Add an XMLTV guide source."),
    ),
    Command::new(
        S::Epg,
        "",
        "epg.manage_sources",
        key("Assign, prioritize and remove guide sources."),
    ),
    Command::new(
        S::Epg,
        "updates",
        "epg.update_now",
        key("Download guide data now."),
    ),
    Command::new(
        S::Epg,
        "storage",
        "epg.clear",
        key("Delete stored guide data until the next update."),
    )
    .confirm(),
    Command::new(
        S::Logos,
        "",
        "logos.clear_cache",
        key("Drop downloaded logo images."),
    ),
    Command::new(
        S::History,
        "history",
        "history.clear",
        key("Forget watch history."),
    )
    .confirm(),
    Command::new(
        S::Search,
        "",
        "search.clear_history",
        key("Forget earlier search queries."),
    )
    .confirm(),
    Command::new(
        S::Parental,
        "",
        "parental.change_pin",
        key("Set or change the parental PIN."),
    ),
    Command::new(
        S::Remote,
        "mapping",
        "remote.customize",
        key("Rebind keys per screen."),
    ),
    Command::new(
        S::Remote,
        "mapping",
        "remote.restore_defaults",
        key("Drop every key customization."),
    )
    .confirm()
    .resets(&["remote.key_overrides"]),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The table is built at compile time; this runs the builders to check
    /// that a new command just runs, and that each builder adds only its
    /// own part.
    #[test]
    fn a_new_command_runs_at_once_until_the_builders_add_to_it() {
        let plain = Command::new(S::Epg, "", "epg.x", "S.");
        assert_eq!(
            plain,
            Command {
                key: "epg.x",
                section: S::Epg,
                subsection: None,
                confirm: false,
                requires_restart: false,
                resets: &[],
                summary: "S.",
            }
        );
        assert_eq!(
            Command::new(S::Epg, "storage", "epg.x", "S.").subsection,
            Some("storage")
        );
        let confirm = plain.confirm();
        assert!(confirm.confirm && !confirm.requires_restart && confirm.resets.is_empty());
        let restart = plain.restart();
        assert!(restart.requires_restart && !restart.confirm);
        let resets = plain.resets(&["epg.keep_past"]);
        assert_eq!(resets.resets, ["epg.keep_past"]);
        assert!(!resets.confirm && !resets.requires_restart);
    }
}
