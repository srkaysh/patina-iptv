//! A delayed playback choice: what a viewer picked, kept across a wait (a PIN,
//! a capacity wait, a guide page, a replacement catalog) and checked again
//! before it plays.
//!
//! One rule: **a choice still names the same channel** when its key finds a row
//! now whose resolution authority is the one captured; an archive choice also
//! needs the same guide offset and, for an exact listing, the same airing in
//! the guide. A choice that does not hold again is not played on whatever row
//! has taken the old position.
//!
//! The answer is a [`Remapped`], which only this module can make: a caller
//! cannot say "still the same channel" by building one.

use iptv_core::guide::{Schedule, unix_of};

use crate::combined::{epg_channel, live_identity};
use crate::playback::{Archive, ArchiveCheck, ResolutionAuthority};

/// The resolution authority of `channel` in `schedule`, if it comes from a
/// stored source.
fn authority_of(schedule: &dyn Schedule, channel: usize) -> Option<ResolutionAuthority> {
    let (epg, local) = epg_channel(schedule, channel)?;
    epg.resolution_authority(local)
}

/// The guide offset of `channel`, in minutes.
pub fn guide_offset(schedule: &dyn Schedule, channel: usize) -> i32 {
    epg_channel(schedule, channel).map_or(0, |(epg, local)| epg.epg_offset_minutes(local))
}

/// Where a remapped archive choice plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CatchUp {
    /// The guide minute of the airing's start on the schedule asked.
    pub start: i32,
    /// The seek offset into it, in seconds.
    pub offset: i32,
    /// The exact listing, when the choice had one.
    pub window: Option<Archive>,
}

/// A delayed choice that still names its channel: the row it has now and, for
/// an archive choice, where it plays. Made only by [`DelayedChoice::remap`]
/// and [`PendingArchive::remap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Remapped {
    row: usize,
    catch_up: Option<CatchUp>,
}

impl Remapped {
    pub fn row(&self) -> usize {
        self.row
    }

    /// `None` for a live choice.
    pub fn catch_up(&self) -> Option<CatchUp> {
        self.catch_up
    }
}

/// Identity and UTC survive a catalog reorder or a different guide epoch.
#[derive(Clone)]
pub struct PendingArchive {
    key: String,
    at: i64,
    offset: i32,
    window: Option<Archive>,
    authority: Option<ResolutionAuthority>,
    guide_offset: i32,
}

impl PendingArchive {
    pub fn capture(
        schedule: &dyn Schedule,
        channel: usize,
        start: i32,
        offset: i32,
        window: Option<Archive>,
    ) -> Option<Self> {
        Some(Self {
            key: schedule.channel_key(channel)?,
            at: window.map_or_else(|| unix_of(schedule, start), |w| w.start),
            offset,
            window,
            authority: authority_of(schedule, channel),
            guide_offset: guide_offset(schedule, channel),
        })
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn window(&self) -> Option<Archive> {
        self.window
    }

    pub fn authority(&self) -> Option<&ResolutionAuthority> {
        self.authority.as_ref()
    }

    /// The same choice at another seek offset: never another airing or source.
    pub fn at_offset(mut self, offset: i32) -> Self {
        self.offset = offset;
        self
    }

    /// A provisional remap can wait for a missing page. Admission and
    /// publication both require a loaded, still replayable occurrence.
    pub fn confirmed(&self, schedule: &dyn Schedule, channel: usize, now: i64) -> bool {
        let Some(window) = self.window else {
            return false;
        };
        let Some((epg, local)) = epg_channel(schedule, channel) else {
            return false;
        };
        let days = schedule.catchup_days(channel);
        days > 0
            && window.start <= now
            && window.start >= now.saturating_sub(i64::from(days) * iptv_epg::DAY)
            && epg.matches_archive(local, window, ArchiveCheck::RequireOccurrence)
    }

    /// An explicit menu choice binds the full channel even for a guide gap.
    pub fn remap_listing(&self, schedule: &dyn Schedule) -> Option<(usize, i32)> {
        self.locate(schedule, true)
    }

    pub fn remap(&self, schedule: &dyn Schedule) -> Option<Remapped> {
        let (row, start) = self.locate(schedule, self.window.is_some())?;
        Some(Remapped {
            row,
            catch_up: Some(CatchUp {
                start,
                offset: self.offset,
                window: self.window,
            }),
        })
    }

    fn locate(&self, schedule: &dyn Schedule, require_same_channel: bool) -> Option<(usize, i32)> {
        let channel = schedule.find_channel(&self.key)?;
        if guide_offset(schedule, channel) != self.guide_offset {
            return None;
        }
        let authority = authority_of(schedule, channel);
        let matches = match (&self.authority, &authority) {
            (Some(before), Some(after)) if !require_same_channel => before.same_source(after),
            _ => authority == self.authority,
        };
        if !matches {
            return None;
        }
        if let Some(window) = self.window {
            let (epg, local) = epg_channel(schedule, channel)?;
            if !epg.matches_archive(local, window, ArchiveCheck::AllowPendingPage) {
                return None;
            }
        }
        let seconds = self.at.checked_sub(schedule.epoch_unix())?;
        if self.window.is_none() && seconds.rem_euclid(60) != 0 {
            return None;
        }
        let start = i32::try_from(seconds.div_euclid(60)).ok()?;
        Some((channel, start))
    }
}

/// What a viewer chose, to be checked again after a delay.
#[derive(Clone)]
pub enum DelayedChoice {
    /// A live channel: its key and the live identity it had (source,
    /// incarnation and channel id), so a provider's edit of the channel's
    /// other details keeps it the same channel.
    Live {
        key: String,
        identity: Option<iptv_core::live::Identity>,
    },
    /// A guide program to replay.
    Archive(Box<PendingArchive>),
}

impl DelayedChoice {
    /// A live choice of the channel `key` finds now; `None` when no row has it.
    pub fn live(schedule: &dyn Schedule, key: String) -> Option<Self> {
        let row = schedule.find_channel(&key)?;
        Some(Self::Live {
            key,
            identity: live_identity(schedule, row),
        })
    }

    /// The choice still names its channel: where it plays now.
    pub fn remap(&self, schedule: &dyn Schedule) -> Option<Remapped> {
        match self {
            Self::Live { key, identity } => {
                let row = schedule.find_channel(key)?;
                (live_identity(schedule, row) == *identity).then_some(Remapped {
                    row,
                    catch_up: None,
                })
            }
            Self::Archive(choice) => choice.remap(schedule),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EpgSchedule;
    use crate::playback::SourceAuthority;
    use iptv_providers::SecretUrl;
    use iptv_providers::model::{M3uSourceConfig, SourceConfig};

    const EPOCH: i64 = 1_800_000_000;

    /// Two generated catch-up channels. `sourced` binds them to a stored
    /// source incarnation; `logo` edits the first channel's record (not its
    /// key); `reversed` swaps the rows.
    fn guide(reversed: bool, incarnation: Option<&str>, logo: &str) -> EpgSchedule {
        guide_with_id(reversed, incarnation, logo, "")
    }

    /// `guide` with the first channel's id replaced by `id` (not empty): the same
    /// key (name and URL), another channel id.
    fn guide_with_id(
        reversed: bool,
        incarnation: Option<&str>,
        logo: &str,
        id: &str,
    ) -> EpgSchedule {
        let parsed = iptv_providers::m3u::parse_m3u(&format!(
            concat!(
                "#EXTM3U\n",
                "#EXTINF:-1 tvg-id=\"generated-one\" catchup=\"shift\" catchup-days=\"3\"{},Generated one\n",
                "https://example.test/one.ts\n",
                "#EXTINF:-1 tvg-id=\"generated-two\" catchup=\"shift\" catchup-days=\"3\",Generated two\n",
                "https://example.test/two.ts\n",
            ),
            if logo.is_empty() {
                String::new()
            } else {
                format!(" tvg-logo=\"{logo}\"")
            }
        ));
        let mut channels = parsed.channels.items;
        if !id.is_empty() {
            channels[0].id = iptv_providers::ContentId::from_stored(id);
        }
        if reversed {
            channels.reverse();
        }
        let schedule = EpgSchedule::from_catalog(
            &parsed.groups,
            &channels,
            iptv_epg::GuideStore::default(),
            EPOCH,
        );
        // The cold page: an exact airing can be remapped before it is verified.
        let schedule = schedule.held_only(EPOCH - 600, EPOCH + 600);
        schedule.with_source_authority(incarnation.map(|incarnation| {
            std::sync::Arc::new(SourceAuthority::new(
                7,
                incarnation.into(),
                SourceConfig::M3u(M3uSourceConfig {
                    location: SecretUrl::new("https://example.test/generated.m3u"),
                    user_agent: None,
                    referrer: None,
                    origin: None,
                }),
            ))
        }))
    }

    fn key(schedule: &EpgSchedule) -> String {
        schedule.channel_key(0).unwrap()
    }

    #[test]
    fn a_live_choice_names_the_channel_by_key_and_live_identity() {
        let before = guide(false, Some("first"), "");
        let choice = DelayedChoice::live(&before, key(&before)).unwrap();
        let live = |row| {
            Some(Remapped {
                row,
                catch_up: None,
            })
        };
        assert_eq!(choice.remap(&before), live(0));
        // A reordered catalog moves the row; the key follows it.
        assert_eq!(choice.remap(&guide(true, Some("first"), "")), live(1));
        // A provider's edit of the record's other details (a new logo) keeps
        // it the same channel (owner decision 26).
        assert_eq!(
            choice.remap(&guide(false, Some("first"), "new.png")),
            live(0)
        );
        // Another incarnation of the source and a removed channel are never
        // the same channel.
        assert_eq!(choice.remap(&guide(false, Some("second"), "")), None);
        assert_eq!(choice.remap(&iptv_core::guide::SyntheticSchedule), None);
        assert!(DelayedChoice::live(&before, "no such key".into()).is_none());
    }

    /// The channel id half of the live identity is the channel's key: a
    /// schedule gives a channel its key from its id, so the key lookup has
    /// already found the row with the captured channel id, and no guide can
    /// hold a row with the same key and another id. A mutation that skips
    /// the id in the comparison is therefore equivalent today; this test
    /// fails the day key and id come apart, and the identity's own channel
    /// check starts to matter.
    #[test]
    fn a_live_choices_key_is_its_identitys_channel_id() {
        let before = guide(false, Some("first"), "");
        let identity = live_identity(&before, 0).unwrap();
        assert_eq!(
            Some(identity.channel.as_str()),
            before.channel_key(0).as_deref()
        );
        let other_id = guide_with_id(false, Some("first"), "", "generated-other");
        assert_ne!(other_id.channel_key(0), before.channel_key(0));
        let choice = DelayedChoice::live(&before, key(&before)).unwrap();
        assert_eq!(choice.remap(&other_id), None, "another id is another key");
    }

    #[test]
    fn a_live_choice_of_a_channel_without_a_source_holds_while_it_has_none() {
        let before = guide(false, None, "");
        let choice = DelayedChoice::live(&before, key(&before)).unwrap();
        assert!(choice.remap(&guide(true, None, "")).is_some());
        assert_eq!(choice.remap(&guide(false, Some("first"), "")), None);
    }

    #[test]
    fn an_archive_choice_follows_its_airing_and_the_source() {
        let before = guide(false, Some("first"), "");
        let minute = PendingArchive::capture(&before, 0, -1800, 73, None).unwrap();
        let moved = guide(true, Some("first"), "");
        let remapped = minute.remap(&moved).unwrap();
        assert_eq!(remapped.row(), 1);
        // The same UTC moment on the same epoch keeps its minute.
        assert_eq!(
            remapped.catch_up(),
            Some(CatchUp {
                start: -1800,
                offset: 73,
                window: None
            })
        );
        // A minute-based retry follows the same source's record edits, but not
        // a recreated source.
        assert!(
            minute
                .remap(&guide(false, Some("first"), "new.png"))
                .is_some()
        );
        assert!(minute.remap(&guide(false, Some("second"), "")).is_none());
        // The seek changes the offset only.
        let sought = minute.clone().at_offset(13).remap(&moved).unwrap();
        assert_eq!(sought.catch_up().map(|c| c.offset), Some(13));
    }

    #[test]
    fn an_exact_listing_choice_needs_the_whole_authority_and_its_window() {
        let before = guide(false, Some("first"), "");
        let window = Some(Archive {
            start: EPOCH - 3600,
            end: EPOCH - 3540,
        });
        let exact = PendingArchive::capture(&before, 0, -60, 0, window).unwrap();
        assert!(exact.remap(&guide(true, Some("first"), "")).is_some());
        assert!(
            exact
                .remap(&guide(false, Some("first"), "new.png"))
                .is_none()
        );
        assert!(exact.remap(&guide(false, Some("second"), "")).is_none());
        // A menu choice binds the whole channel even without a window.
        let minute = PendingArchive::capture(&before, 0, -1800, 0, None).unwrap();
        assert!(
            minute
                .remap_listing(&guide(false, Some("first"), ""))
                .is_some()
        );
        assert!(
            minute
                .remap_listing(&guide(false, Some("first"), "new.png"))
                .is_none()
        );
    }

    #[test]
    fn an_archive_choice_expires_when_the_guide_time_or_the_alignment_changes() {
        use iptv_core::organization::GroupPreferences;
        let schedule = guide(false, Some("first"), "");
        let pending = PendingArchive::capture(&schedule, 0, -60, 0, None).unwrap();
        assert!(pending.remap(&schedule).is_some());
        schedule.set_organization(crate::Organization {
            group_preferences: [(
                "__other__".into(),
                GroupPreferences {
                    epg_offset_minutes: 30,
                    ..GroupPreferences::default()
                },
            )]
            .into(),
            ..crate::Organization::default()
        });
        assert_eq!(guide_offset(&schedule, 0), 30);
        assert!(pending.remap(&schedule).is_none());
        // A window-less start off a minute boundary is not replayed.
        let mut off_minute =
            PendingArchive::capture(&guide(false, Some("first"), ""), 0, 0, 0, None).unwrap();
        off_minute.at += 1;
        assert!(off_minute.remap(&guide(false, Some("first"), "")).is_none());
    }

    #[test]
    fn a_choice_is_confirmed_only_for_a_replayable_exact_airing() {
        let schedule = guide(false, Some("first"), "");
        let start = EPOCH - 3600;
        let window = Archive {
            start,
            end: start + 60,
        };
        let exact = PendingArchive::capture(&schedule, 0, -60, 0, Some(window)).unwrap();
        let minute = PendingArchive::capture(&schedule, 0, -60, 0, None).unwrap();
        // No window, no confirmation, whatever the clock.
        assert!(!minute.confirmed(&schedule, 0, EPOCH));
        // Its page is not loaded: the airing cannot be confirmed yet.
        assert!(!exact.confirmed(&schedule, 0, EPOCH));
        // Not before it began; not beyond the channel's catch-up days.
        assert!(!exact.confirmed(&schedule, 0, start - 1));
        assert!(!exact.confirmed(&schedule, 0, start + 3 * iptv_epg::DAY + 1));
    }
}
