//! Typed feature-store contexts for the main window and player windows.

use std::rc::Rc;

use nsh_core::prelude::{Owner, provide_context, use_context};

use crate::playback::picker::Picker;
use crate::stores::backup::BackupStore;
use crate::stores::cast::CastStore;
use crate::stores::channels_list::ChannelsListStore;
use crate::stores::chooser::ChooserStore;
use crate::stores::chrome::ChromeStore;
use crate::stores::custom_groups::CustomGroupsStore;
use crate::stores::device_sync::DeviceSyncStore;
use crate::stores::epg_sources::EpgSourcesStore;
use crate::stores::external_player::ExternalPlayerStore;
use crate::stores::favorites_editor::FavoritesEditorStore;
use crate::stores::guide::GuideStore;
use crate::stores::guide_assign::GuideAssignStore;
use crate::stores::guide_inspect::GuideInspectStore;
use crate::stores::guide_repair::GuideRepairStore;
use crate::stores::media::MediaStore;
use crate::stores::menu::MenuStore;
use crate::stores::multiview::MultiviewStore;
use crate::stores::organization::OrganizationStore;
use crate::stores::panels::PanelsStore;
use crate::stores::parental::ParentalStore;
use crate::stores::pip::PipStore;
use crate::stores::play_bar::PlayBarStore;
use crate::stores::player::PlayerStore;
use crate::stores::player_windows::PlayerWindowsStore;
use crate::stores::playlists::PlaylistsStore;
use crate::stores::rate_match::RateMatchStore;
use crate::stores::recordings::RecordingsStore;
use crate::stores::remote_editor::RemoteEditorStore;
use crate::stores::search::SearchStore;
use crate::stores::settings_screen::SettingsStore;
use crate::stores::shared::SharedStore;
use crate::stores::surfaces::SurfacesStore;
use crate::stores::tune::TuneStore;
use crate::stores::updates::UpdatesStore;
use crate::stores::vod::VodStore;
use crate::stores::wizard::WizardStore;

/// The main window installs every production store.
pub(crate) struct MainStores {
    pub(crate) backup: BackupStore,
    pub(crate) cast: CastStore,
    pub(crate) channels_list: ChannelsListStore,
    pub(crate) chooser: ChooserStore,
    pub(crate) chrome: ChromeStore,
    pub(crate) custom_groups: CustomGroupsStore,
    pub(crate) device_sync: DeviceSyncStore,
    pub(crate) epg_sources: EpgSourcesStore,
    pub(crate) external_player: ExternalPlayerStore,
    pub(crate) favorites_editor: FavoritesEditorStore,
    pub(crate) guide: GuideStore,
    pub(crate) guide_assign: GuideAssignStore,
    pub(crate) guide_inspect: GuideInspectStore,
    pub(crate) guide_repair: GuideRepairStore,
    pub(crate) media: MediaStore,
    pub(crate) menu: MenuStore,
    pub(crate) multiview: MultiviewStore,
    pub(crate) organization: OrganizationStore,
    pub(crate) panels: PanelsStore,
    pub(crate) parental: ParentalStore,
    pub(crate) picker: Picker,
    pub(crate) pip: PipStore,
    pub(crate) play_bar: PlayBarStore,
    pub(crate) player: PlayerStore,
    pub(crate) player_windows: PlayerWindowsStore,
    pub(crate) playlists: PlaylistsStore,
    pub(crate) rate_match: RateMatchStore,
    pub(crate) recordings: RecordingsStore,
    pub(crate) remote_editor: RemoteEditorStore,
    pub(crate) search: SearchStore,
    pub(crate) settings: SettingsStore,
    pub(crate) shared: SharedStore,
    pub(crate) surfaces: SurfacesStore,
    pub(crate) tune: TuneStore,
    pub(crate) updates: UpdatesStore,
    pub(crate) vod: VodStore,
    pub(crate) wizard: WizardStore,
}

/// The store set provided by a window's root.
#[derive(Clone)]
pub(crate) enum WindowSet {
    Main(Rc<MainStores>),
    Secondary(Rc<SecondaryStores>),
}

#[derive(Clone)]
pub(crate) enum WindowLookup {
    Installing,
    Ready(Owner, WindowSet),
    #[cfg(test)]
    Fixture(Owner, FixtureStores),
}

impl WindowSet {
    /// Shadows the parent while the secondary root constructs its stores.
    pub(crate) fn begin_secondary(owner: Owner) {
        owner.run(|| provide_context(WindowLookup::Installing));
    }

    /// Installs a complete set on the given window root.
    pub(crate) fn provide(self, owner: Owner) {
        owner.run(|| provide_context(WindowLookup::Ready(owner, self)));
    }

    /// Resolves a live, fully constructed window.
    pub(crate) fn of(owner: Owner) -> Option<Self> {
        match owner.run(Self::lookup) {
            WindowLookup::Ready(_, window) => Some(window),
            _ => None,
        }
    }

    /// Resolves a picker only on the owner that published it.
    pub(crate) fn picker(owner: Owner) -> Option<Picker> {
        if !owner.is_live() {
            return None;
        }
        let lookup = owner.run(Self::lookup);
        let installed = match &lookup {
            WindowLookup::Installing => return None,
            WindowLookup::Ready(installed, _) => *installed,
            #[cfg(test)]
            WindowLookup::Fixture(installed, _) => *installed,
        };
        (owner == installed).then(|| lookup.picker()).flatten()
    }

    /// Resolves the current window while running under its owner.
    pub(crate) fn lookup() -> WindowLookup {
        use_context().unwrap_or(WindowLookup::Installing)
    }
}

// The secondary layout and the projections share the same field list.
macro_rules! shared_stores {
    ($($field:ident: $ty:ty $(=> $copy:ident)?),+ $(,)?) => {
        pub(crate) struct SecondaryStores {
            $(pub(crate) $field: $ty,)+
        }
        impl WindowLookup {
            $(pub(crate) fn $field(self) -> Option<$ty> {
                self.project(|window| Some(match window {
                    WindowSet::Main(stores) => stores.$field$(.$copy())?,
                    WindowSet::Secondary(stores) => stores.$field$(.$copy())?,
                }))
            })+
        }
    };
}

impl WindowLookup {
    /// The owner the window set was installed on.
    pub(crate) fn owner(&self) -> Option<Owner> {
        match self {
            WindowLookup::Installing => None,
            WindowLookup::Ready(owner, _) => Some(*owner),
            #[cfg(test)]
            WindowLookup::Fixture(owner, _) => Some(*owner),
        }
    }

    fn project<T: Clone + 'static>(
        self,
        select: impl FnOnce(&WindowSet) -> Option<T>,
    ) -> Option<T> {
        match self {
            WindowLookup::Installing => None,
            WindowLookup::Ready(_, window) => select(&window),
            #[cfg(test)]
            WindowLookup::Fixture(_, stores) => stores.get(),
        }
    }

    /// Select a handle available only in the main window.
    pub(crate) fn main<T: Clone + 'static>(
        self,
        select: impl FnOnce(&MainStores) -> T,
    ) -> Option<T> {
        self.project(|window| match window {
            WindowSet::Main(stores) => Some(select(stores)),
            WindowSet::Secondary(_) => None,
        })
    }
}

shared_stores!(
    channels_list: ChannelsListStore,
    chooser: ChooserStore,
    chrome: ChromeStore,
    guide: GuideStore,
    media: MediaStore,
    menu: MenuStore,
    organization: OrganizationStore,
    panels: PanelsStore,
    parental: ParentalStore,
    picker: Picker => clone,
    pip: PipStore,
    play_bar: PlayBarStore,
    player: PlayerStore,
    player_windows: PlayerWindowsStore,
    search: SearchStore,
    shared: SharedStore,
    tune: TuneStore,
);

/// The stores a focused test explicitly provides. Its context shadows every
/// ancestor as a unit, including when the fixture contains no stores.
#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct FixtureStores(Vec<Rc<dyn std::any::Any>>);

#[cfg(test)]
impl FixtureStores {
    pub(crate) fn with<T: Clone + 'static>(mut self, store: T) -> Self {
        self.0.push(Rc::new(store));
        self
    }

    pub(crate) fn provide(self) {
        provide_context(WindowLookup::Fixture(Owner::current(), self));
    }

    fn get<T: Clone + 'static>(&self) -> Option<T> {
        self.0
            .iter()
            .find_map(|store| store.downcast_ref::<T>().cloned())
    }
}
