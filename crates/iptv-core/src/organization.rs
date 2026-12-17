//! Stored channel and group organization values.

use std::collections::HashSet;

/// An explicit sort choice for a playlist or guide list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    Provider,
    Name,
    NameDescending,
    LastWatched,
    OldestWatched,
    MostWatched,
    LeastWatched,
    #[default]
    Manual,
}

impl Sort {
    pub fn uses_watch_history(self) -> bool {
        matches!(
            self,
            Self::LastWatched | Self::OldestWatched | Self::MostWatched | Self::LeastWatched
        )
    }
}

/// Preferences scoped to one named live channel group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GroupPreferences {
    pub sort: Sort,
    pub favorites_only: bool,
    pub external_player: bool,
    pub epg_offset_minutes: i32,
}

pub const GROUP_EPG_OFFSET_MIN: i32 = -12 * 60;
pub const GROUP_EPG_OFFSET_MAX: i32 = 14 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupPreference {
    FavoritesOnly(bool),
    ExternalPlayer(bool),
    EpgOffsetMinutes(i32),
}

/// How a channel's playback is blocked by guide preferences.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Block {
    #[default]
    None,
    Channel,
    Group,
}

/// Explicit guide blocks and the channels affected by blocked groups.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Blocks {
    pub channels: HashSet<String>,
    pub groups: HashSet<String>,
    pub members: HashSet<String>,
}

impl Blocks {
    /// Direct blocks take precedence when a channel has both kinds of block.
    pub fn channel(&self, id: &str) -> Block {
        if self.channels.contains(id) {
            Block::Channel
        } else if self.members.contains(id) {
            Block::Group
        } else {
            Block::None
        }
    }
}

/// Which type of guide entry is directly blocked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockKind {
    Channel,
    Group,
}

/// How the block of a channel or group reads to the viewer, from its kind
/// and its [`Block`]. A channel can be blocked itself or only through its
/// group; a group is blocked or not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockReading {
    Unblocked,
    Blocked,
    /// A channel blocked only through its group.
    ByGroup,
}

impl BlockReading {
    pub fn of(kind: BlockKind, block: Block) -> Self {
        match (kind, block) {
            (_, Block::None) => Self::Unblocked,
            (BlockKind::Channel, Block::Group) => Self::ByGroup,
            _ => Self::Blocked,
        }
    }

    /// What a toggle of this entry's own block does.
    pub fn toggle(self) -> BlockToggle {
        match self {
            Self::ByGroup => BlockToggle::BlockedByGroup,
            Self::Unblocked => BlockToggle::Set { blocked: true },
            Self::Blocked => BlockToggle::Set { blocked: false },
        }
    }
}

/// The outcome of toggling the block of a channel or group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockToggle {
    /// Its group blocks the channel: the channel's own block cannot be
    /// toggled until the group is unblocked.
    BlockedByGroup,
    /// Block or unblock the entry itself.
    Set { blocked: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub hidden: bool,
}
/// An edit that can be applied to the stored channel or group organization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Visibility,
    ResetName,
    Earlier,
    Later,
    First,
    Last,
    ResetOrder,
    HideSelected,
    ShowSelected,
    HideAll,
    ShowAll,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_reads_and_toggles_by_kind_and_state() {
        // (kind, block, reading, toggle)
        use BlockKind::{Channel, Group};
        use BlockReading::{Blocked, ByGroup, Unblocked};
        let set = |blocked| BlockToggle::Set { blocked };
        for (kind, block, reading, toggle) in [
            (Channel, Block::None, Unblocked, set(true)),
            (Channel, Block::Channel, Blocked, set(false)),
            // Only through its group: the channel's own block is refused.
            (Channel, Block::Group, ByGroup, BlockToggle::BlockedByGroup),
            // A group is blocked itself or not, never by a group.
            (Group, Block::None, Unblocked, set(true)),
            (Group, Block::Group, Blocked, set(false)),
            (Group, Block::Channel, Blocked, set(false)),
        ] {
            assert_eq!(BlockReading::of(kind, block), reading, "{kind:?} {block:?}");
            assert_eq!(reading.toggle(), toggle, "{kind:?} {block:?}");
        }
    }
}
