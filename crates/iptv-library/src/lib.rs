//! Portable playlist and guide models, source policies and organization data.
#![forbid(unsafe_code)]

mod records;
pub mod stacks;
use iptv_epg::UnixTime;
use iptv_providers::{GroupId, SecretUrl};
pub use records::{ChannelScope, CustomGroup, GuideSnapshot, StoredSource};

/// Row id of a source. Overlay keys are `(SourceId, ContentId)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceId(pub i64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourcePolicy {
    pub enabled: bool,
    /// Zero disables periodic refresh. Foreground scheduling only.
    pub refresh_seconds: u32,
    pub refresh_on_start: bool,
}
impl Default for SourcePolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            refresh_seconds: 0,
            refresh_on_start: true,
        }
    }
}
impl SourcePolicy {
    /// Failed attempts count too: a failed import cannot create a tight retry loop.
    pub fn due(self, now: i64, last_attempt: Option<i64>, startup: bool) -> bool {
        self.enabled
            && ((startup && self.refresh_on_start)
                || (self.refresh_seconds > 0
                    && last_attempt
                        .is_none_or(|t| now.saturating_sub(t) >= i64::from(self.refresh_seconds))))
    }
}

/// One guide source of a playlist source. `Debug` is safe: the address is
/// a redacting [`SecretUrl`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuideSource {
    /// Its feed id in the stored guide (unique within the playlist source).
    pub feed: iptv_epg::FeedId,
    /// `None`: added by the user. `Some(n)`: the provider's n-th own guide.
    pub provider_index: Option<u32>,
    /// May carry credentials (Xtream `xmltv.php`).
    pub url: SecretUrl,
    /// The name the user gave it.
    pub name: Option<String>,
    pub enabled: bool,
    /// Added to every program time of the feed (minutes).
    pub shift_minutes: i32,
}

impl GuideSource {
    pub fn is_provider(&self) -> bool {
        self.provider_index.is_some()
    }
}

/// A guide source already configured on another playlist, offered for reuse
/// without re-entering its link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReusableGuideSource {
    pub url: SecretUrl,
    pub name: Option<String>,
    /// Names of the other playlist(s) currently using this guide source.
    pub playlists: Vec<String>,
}

/// The last download of one feed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedResult {
    pub feed: iptv_epg::FeedId,
    pub attempted_at: UnixTime,
    /// `None`: it loaded.
    pub error: Option<ImportErrorKind>,
    /// What was stored from it (bound EPG channels and their programs).
    pub channel_count: u64,
    pub program_count: u64,
    /// The channels it lists (0 for a guide stored before schema v6).
    pub listed_count: u64,
}

/// A channel one of the stored feeds lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuideChannel {
    pub feed: iptv_epg::FeedId,
    pub epg_channel: String,
    /// Its first display name, when the feed gave one.
    pub name: Option<String>,
    /// A playlist channel takes its guide from it.
    pub assigned: bool,
}

/// A list whose order the user can set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrderScope {
    /// The all-channels list.
    All,
    /// One provider group.
    Group(GroupId),
}

impl OrderScope {
    pub fn key(&self) -> &str {
        match self {
            Self::All => "",
            Self::Group(g) => g.as_str(),
        }
    }
}

/// Row id of a custom group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CustomGroupId(pub i64);

/// Why an import failed, coarse enough to persist and show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ImportErrorKind {
    /// DNS, connect, TLS or reset.
    Network,
    Timeout,
    HttpStatus,
    InvalidBody,
    InvalidConfig,
    /// Xtream `auth = 0`, Stalker login rejected.
    AccountRejected,
    /// Stalker token/session failures.
    AuthFailed,
    /// Stalker device blocked or bound to another device id.
    Blocked,
    Canceled,
    /// A picked playlist file could not be read again: moved, deleted, or
    /// the app's access to it was revoked (#551).
    FileUnavailable,
    Other,
}

impl ImportErrorKind {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Network => "network",
            Self::Timeout => "timeout",
            Self::HttpStatus => "http_status",
            Self::InvalidBody => "invalid_body",
            Self::InvalidConfig => "invalid_config",
            Self::AccountRejected => "account_rejected",
            Self::AuthFailed => "auth_failed",
            Self::Blocked => "blocked",
            Self::Canceled => "canceled",
            Self::FileUnavailable => "file_unavailable",
            Self::Other => "other",
        }
    }

    /// Unknown slugs (written by a newer build) read as [`Self::Other`].
    /// `cancelled`, the slug before schema 25, still reads as canceled.
    pub fn from_slug(slug: &str) -> Self {
        if slug == "cancelled" {
            return Self::Canceled;
        }
        [
            Self::Network,
            Self::Timeout,
            Self::HttpStatus,
            Self::InvalidBody,
            Self::InvalidConfig,
            Self::AccountRejected,
            Self::AuthFailed,
            Self::Blocked,
            Self::Canceled,
            Self::FileUnavailable,
        ]
        .into_iter()
        .find(|k| k.slug() == slug)
        .unwrap_or(Self::Other)
    }
}

#[cfg(test)]
mod import_error_kind_tests {
    use super::ImportErrorKind;

    #[test]
    fn slugs_round_trip_and_the_old_canceled_slug_still_reads() {
        assert_eq!(ImportErrorKind::Canceled.slug(), "canceled");
        assert_eq!(
            ImportErrorKind::from_slug("canceled"),
            ImportErrorKind::Canceled
        );
        // Written by builds before schema 25.
        assert_eq!(
            ImportErrorKind::from_slug("cancelled"),
            ImportErrorKind::Canceled
        );
        assert_eq!(ImportErrorKind::from_slug("newer"), ImportErrorKind::Other);
    }
}

impl From<&iptv_providers::ProviderError> for ImportErrorKind {
    fn from(error: &iptv_providers::ProviderError) -> Self {
        Self::from_slug(error.import_error_slug())
    }
}

use iptv_epg::MatchKind;
use iptv_providers::model::SourceKind;

/// Import facts for one kind of title on one playlist. Retained titles
/// and the last failure can coexist during a new refresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VodCatalog {
    pub source: SourceId,
    pub eligible: bool,
    pub imports_enabled: bool,
    pub has_titles: bool,
    pub importing: bool,
    pub failed: Option<ImportErrorKind>,
}

/// A stored playlist, as listed. Carries no secrets but the guide
/// addresses, which redact themselves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Playlist {
    /// A reused numeric ID must not inherit an open editor or confirmation.
    pub incarnation: String,
    pub policy: SourcePolicy,
    pub id: SourceId,
    pub name: String,
    pub kind: SourceKind,
    /// Live channels of the last successful import.
    pub channels: u32,
    /// Its catalog has movies, and series (an embedded series of a movie
    /// list counts as a series, as the catalog lists it).
    pub has_movies: bool,
    pub has_series: bool,
    /// The last successful import could not download its movies, or its
    /// series (kind only); the rest of it was kept.
    pub movies_failed: Option<ImportErrorKind>,
    pub series_failed: Option<ImportErrorKind>,
    pub updated_at: Option<i64>,
    /// The last refresh failed (and when); the channels before it remain.
    pub failed: Option<(ImportErrorKind, Option<i64>)>,
    /// Its guide sources in the user's order.
    pub guides: Vec<GuideSource>,
    /// The last guide download failed (its stored guide stays).
    pub guide_failed: bool,
    /// The User-Agent its requests send (M3U and Xtream only).
    pub user_agent: Option<String>,
    /// An M3U playlist read from a file (no link to change).
    pub from_file: bool,
    /// A file playlist this device reads again from where it was picked
    /// (#551). A file playlist without it is a saved copy: its refresh
    /// reads that copy again, until its file is located.
    pub linked: bool,
}

/// One guide source with how its last download went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceLine {
    pub source: GuideSource,
    pub result: Option<FeedResult>,
}

/// A channel's guide.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Matched by its guide id and name (no choice saved).
    Automatic,
    NoGuide,
    Channel {
        feed: iptv_epg::FeedId,
        epg_channel: String,
    },
}

/// What a channel's guide is now: the saved choice and the guide channel
/// its stored programs come from (with how it was matched).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Current {
    pub choice: Option<Choice>,
    pub bound: Option<(iptv_epg::FeedId, String, MatchKind)>,
    /// True when the channel has a saved EPG override whose source does not
    /// map to a known feed id (for example, a legacy or imported override).
    pub has_legacy_override: bool,
}

pub mod guides;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrganizationScope {
    Channels,
    Groups,
    Favorites,
    GroupChannels(GroupId),
    CustomChannels(CustomGroupId),
}

impl OrganizationScope {
    /// Finds the channel list of a provider or custom group by guide identity.
    pub fn group_channels(id: &str) -> Self {
        if let Some(id) = id.strip_prefix("custom:").and_then(|id| id.parse().ok()) {
            Self::CustomChannels(CustomGroupId(id))
        } else {
            Self::GroupChannels(GroupId::from_stored(id))
        }
    }
}

/// Source-scoped application query and guide-inspection values.
pub mod inspection;

/// Transactional guide repair contract values.
pub mod guide_repair;

#[cfg(test)]
mod tests;
