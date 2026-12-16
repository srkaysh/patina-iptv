//! The last channel before the guide: at a cold start the stored source's
//! last channel starts from its one stored row as soon as the store is
//! open ([`early`], from `data::start`), in parallel with reading the
//! catalog and the guide window, as the reference app puts video first.
//! Until the guide arrives the full-screen player plays that stream with
//! no catalog channel behind it (`Ui::playing` is `None`); when the guide
//! is shown, [`adopt`] finds the channel in it by key and makes it the
//! playing channel without opening the stream again.
//!
//! Only streams that resolve without the network start early (M3U, and
//! Xtream with the stored account's details); a Stalker channel, a
//! blocked one, or one the store no longer has starts as before, once the
//! guide is shown (`player::source_ready`).

use crate::playback::player::TuneGroup;
use iptv_core::playback::PlaySource;
use iptv_guide::combined::{CombinedSchedule, qualified_key, split_key};
use iptv_guide::playback::{Resolution, resolve};
use iptv_library::StoredSource;
use iptv_providers::id::ContentId;
use iptv_runtime::model::LastWatched;
use nsh_core::prelude::Owner;

use crate::{Playback, ViewMode};

/// The stream surface 0 plays before the guide arrived.
#[derive(Clone, Debug, PartialEq)]
pub struct Early {
    /// The channel's content key (finds it in the guide).
    pub key: String,
    group: Option<String>,
    pub(super) name: String,
    pub source_id: i64,
    pub source: PlaySource,
    pub authority: iptv_guide::playback::ResolutionAuthority,
}

#[cfg(test)]
impl Early {
    /// A generated early stream for order tests.
    pub(crate) fn fixture() -> Self {
        use iptv_providers::{
            SecretUrl,
            model::{M3uSourceConfig, SourceConfig},
        };
        let parsed = iptv_providers::m3u::parse_m3u(concat!(
            "#EXTM3U\n",
            "#EXTINF:-1 tvg-id=\"generated-one\",Generated one\n",
            "https://example.test/one.ts\n",
        ));
        let channel = parsed.channels.items[0].clone();
        let authority = iptv_guide::playback::SourceAuthority::new(
            7,
            "fixture".into(),
            SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new("https://example.test/generated.m3u"),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        )
        .resolve(&channel);
        Self {
            key: "generated-one".to_owned(),
            group: None,
            name: "Generated one".to_owned(),
            source_id: 7,
            source: PlaySource::new("https://example.test/one.ts"),
            authority,
        }
    }
}

#[cfg(test)]
impl super::Player {
    /// Surface 0 plays an early stream, as before the guide arrived.
    pub(crate) fn begin_early_fixture(self) {
        self.begin_early(Early::fixture());
    }
}

#[cfg(test)]
mod tests;

impl super::Player {
    fn begin_early(self, channel: Early) {
        self.resume.set(super::Resume::Finished);
        self.set_startup_channel(channel.name.clone());
        self.early.set(Some(channel));
    }

    fn adopt_early(self, key: &str, target: iptv_core::live::ChannelTarget) {
        self.main().key.set(Some(key.to_owned()));
        self.main().channel_target.set(Some(target));
        self.remember_live_channel(key);
        self.early.set(None);
    }
}

/// Startup may claim an available resume only while the wizard is closed
/// and nothing else is playing. Recheck after waiting for the saved row.
fn may_start(ui: Owner, player: super::Player) -> bool {
    player.wants_resume()
        && crate::wiring::settings::flag(iptv_settings::keys::RESUME_LAST_CHANNEL)
        && !crate::root::wizard::is_open_untracked(ui)
        && crate::root::player::playing_untracked(ui).is_none()
        && player.recorded.with_untracked(Option::is_none)
        && player.vod.with_untracked(Option::is_none)
}

/// Where Back should land if no saved group or favorite matches.
pub(crate) enum GuideFocus {
    ShowChannelIfUnmatched,
    KeepIfUnmatched,
}

pub(crate) struct Candidate {
    pub(crate) channel: usize,
    pub(crate) name: String,
    pub(crate) group: Option<String>,
}

/// Resolve the saved row only after the startup checks. A PIN can be
/// canceled or the channel can move, so use the admitted row and name.
pub(crate) fn start(ui: Owner, focus: GuideFocus, resolve: impl FnOnce() -> Option<Candidate>) {
    let Some(player) = crate::root::player::try_player(ui) else {
        return;
    };
    if !may_start(ui, player) {
        return;
    }
    let Some(Candidate {
        channel,
        name,
        group,
    }) = resolve()
    else {
        return;
    };
    if !player.request_resume() {
        return;
    }
    crate::root::live_tune::admitted(ui, player, channel, name, move |channel, name| {
        if !player.resume_pending() {
            return;
        }
        super::play(ui, channel, Playback::Live, TuneGroup::Saved(group.clone()));
        if crate::root::player::playing_untracked(ui) != Some(channel) {
            return;
        }
        player.set_startup_channel(name);
        match focus {
            GuideFocus::ShowChannelIfUnmatched => {
                crate::guide::lists::show_resumed(ui, channel, group.as_deref())
            }
            GuideFocus::KeepIfUnmatched => {
                crate::guide::lists::resumed(ui, channel, group.as_deref())
            }
        }
        crate::root::chrome::apply(
            ui,
            crate::root::chrome::ChromeCommand::ApplyMode(
                crate::kit::mode::Action::EnterFullscreen,
            ),
        );
        crate::root::panels::show_playing(ui);
    });
}

/// Startup, with the store open: starts `stored`'s last channel full
/// screen when it may resume and resolves from the store alone. False
/// when it does not start (the guide's arrival resumes it, if anything).
pub async fn early(ui: Owner, stored: &StoredSource, combined: Option<LastWatched>) -> bool {
    let runtime = crate::wiring::runtime_owner::runtime();
    let generation = runtime.browser_generation();
    let Some(player) = crate::root::player::try_player(ui) else {
        return false;
    };
    if !may_start(ui, player) {
        return false;
    }
    let Some(context) = iptv_runtime::Runtime::stored_playback_context(&stored.source.config)
    else {
        return false;
    };
    let in_combined = combined.is_some();
    let Some(LastWatched {
        channel: key,
        group,
    }) = combined.or_else(|| super::load_last_channel(Some(stored.id)))
    else {
        return false;
    };
    let id = stored.id;
    let key = if in_combined {
        let Some((_, key)) = split_key(&key).filter(|(owner, _)| *owner == id.0) else {
            return false;
        };
        key.to_owned()
    } else {
        key
    };
    let content = ContentId::from_stored(key.clone());
    let row = match iptv_runtime::commands::channel(&runtime, id, content).await {
        Ok(Some(row)) if !row.blocked => row,
        Ok(_) => return false,
        Err(e) => {
            log::warn!("iptv player: the last channel's row: {e}");
            return false;
        }
    };
    if !ui.is_live() || runtime.browser_generation() != generation || !may_start(ui, player) {
        return false;
    }
    let source = match resolve(Some(&context), &row.channel, None, super::clock(None)) {
        Resolution::Play(source) => source,
        Resolution::StalkerLink(_) | Resolution::Unavailable(_) => return false,
    };
    if !runtime.parental_allowed(&iptv_core::parental::Target::live(id.0, &key))
        || !runtime.reserve_live_viewing(0, id, &key)
    {
        return false;
    }
    log::info!("iptv player: resuming the last channel before the guide");
    crate::kit::startup::mark("last channel resolved");
    let main = player.main();
    let mut session = 0;
    let now = crate::root::shared::now_ms(ui);
    main.health.update(|h| session = h.start(true, now));
    crate::root::player::command(
        ui,
        crate::root::player::PlayerCommand::SetPlayback(Playback::Live),
    );
    let authority = iptv_runtime::Runtime::stored_source_authority(stored).resolve(&row.channel);
    player.begin_early(Early {
        authority: authority.clone(),
        source_id: stored.id.0,
        key,
        group,
        name: row.channel.name,
        source: source.clone(),
    });
    super::load_authorized(ui, 0, session, source, Some(authority));
    if player.early.with_untracked(Option::is_none) {
        return false;
    }
    crate::root::chrome::apply(
        ui,
        crate::root::chrome::ChromeCommand::ApplyMode(crate::kit::mode::Action::EnterFullscreen),
    );
    true
}

/// Whether surface 0 plays an early stream (no catalog channel yet).
pub fn playing(owner: Owner) -> bool {
    crate::root::player::player(owner)
        .early
        .with(Option::is_some)
}

/// The early stream to open again (a retry before the guide arrived).
pub fn source(owner: Owner) -> Option<Early> {
    crate::root::player::player(owner).early.get_untracked()
}

/// The guide is on screen: the early stream's channel becomes the playing
/// channel, found by key, with its channel banner. True when there was an early
/// stream (also when its channel is gone and it stopped).
pub fn adopt(ui: nsh_core::prelude::Owner) -> bool {
    let Some(player) = crate::root::player::try_player(ui) else {
        return false;
    };
    let Some(early) = player.early.get_untracked() else {
        return false;
    };
    let main = player.main();
    let schedule = crate::wiring::runtime_owner::schedule();
    let key = if let Some(combined) = schedule
        .as_any()
        .and_then(|schedule| schedule.downcast_ref::<CombinedSchedule>())
    {
        // A different playlist can finish first. Leave the stream playing
        // until its own playlist has a catalog to adopt it into.
        if combined.source(early.source_id).is_none() {
            return true;
        }
        qualified_key(early.source_id, &early.key)
    } else {
        early.key
    };
    let Some(channel) = schedule.find_channel(&key) else {
        log::info!("iptv player: the early channel is not in the guide; stopping");
        super::stop(ui);
        crate::root::chrome::apply(
            ui,
            crate::root::chrome::ChromeCommand::ApplyMode(crate::kit::mode::Action::ReturnToBrowse),
        );
        return true;
    };
    if !schedule.playback_eligibility(channel).is_allowed() {
        super::stop(ui);
        crate::root::chrome::apply(
            ui,
            crate::root::chrome::ChromeCommand::ApplyMode(crate::kit::mode::Action::ReturnToBrowse),
        );
        return true;
    }
    // Preparing the early stream already owns this request, even before a
    // native source is published. Adopting its catalog identity keeps that
    // health session and its in-flight preparation.
    let requested = main.source.with_untracked(Option::is_some)
        || main.health.with_untracked(|health| {
            matches!(
                health.phase(),
                iptv_presentation::playback_health::Phase::Resolving
            )
        });
    let target = early.authority.channel_target(key.clone());
    nsh_core::prelude::batch(|| {
        player.adopt_early(&key, target);
        crate::root::player::command(
            ui,
            crate::root::player::PlayerCommand::SetPlaying(Some(channel)),
        );
    });
    crate::guide::favorites::played(&key);
    crate::guide::lists::show_resumed(ui, channel, early.group.as_deref());
    if !requested {
        // It closed meanwhile (stopped, or failed for good): start it as
        // the guide has it.
        crate::playback::player::play(ui, channel, Playback::Live, TuneGroup::Saved(early.group));
    }
    if crate::root::chrome::mode_untracked(ui) == ViewMode::Fullscreen {
        crate::root::panels::show_playing(ui);
    }
    true
}
