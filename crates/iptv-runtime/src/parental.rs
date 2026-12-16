//! Authoritative parental access and credential operations. PIN hashing and
//! durable retry accounting run only on the store worker, never the UI thread.
pub(crate) mod gate;

use crate::Runtime;
pub use gate::{CommittedCredential, Error, VerifiedGrant, ViewingAdmission};
pub(crate) use gate::{Snapshot, TransferredGroups, now_ms, policy_settings};
use iptv_core::parental::{Access, ContentKind, Pin, Policy, Target, UnlockWindow};
use iptv_library::{CustomGroupId, SourceId};
use std::{
    collections::BTreeSet,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use zeroize::Zeroizing;

/// Acknowledge a stale check after the window rejects its gate ticket.
#[cfg(feature = "test-support")]
pub async fn check_discarded() {
    crate::boundary_delay::wait_for_hold("store_results", "parental_check_discarded").await;
}

#[derive(Default)]
pub(crate) struct State {
    pub access: Access,
    pub ready: bool,
    pub has_pin: bool,
    complete: bool,
    epoch: Arc<AtomicU64>,
    settings_epoch: Arc<AtomicU64>,
    policy_revision: Arc<AtomicU64>,
    transferred_groups: Option<TransferredGroups>,
    blocked: BTreeSet<Target>,
    ancestry: std::collections::BTreeMap<Target, Vec<Target>>,
    names: std::collections::BTreeMap<Target, String>,
}

impl State {
    fn lock(&mut self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.settings_epoch.fetch_add(1, Ordering::SeqCst);
        self.access.lock();
        self.transferred_groups = None;
    }

    fn clear_transferred_groups(&mut self, channel: &Target) -> bool {
        if self
            .transferred_groups
            .as_ref()
            .is_some_and(|transfer| transfer.channel == *channel)
        {
            self.transferred_groups = None;
            return true;
        }
        false
    }

    fn granted_for(&self, channel: &Target, grant: &Target, now: u64) -> bool {
        self.access.granted(grant, now)
            || TransferredGroups::allows(self.transferred_groups.as_ref(), channel, grant)
    }

    fn transfer_groups(&self, channel: &Target, now: u64) -> Option<TransferredGroups> {
        let groups: Vec<_> = self
            .ancestry
            .get(channel)?
            .iter()
            .filter(|group| self.blocked.contains(*group) && self.granted_for(channel, group, now))
            .cloned()
            .collect();
        (!groups.is_empty()).then(|| TransferredGroups {
            channel: channel.clone(),
            groups,
        })
    }
}

fn apply_policy(state: &mut State, new: Policy) {
    if state.access.policy == new {
        return;
    }
    let settings = state.access.granted(&Target::settings(), now_ms());
    state.policy_revision.fetch_add(1, Ordering::SeqCst);
    state.lock();
    state.access.policy = new;
    if settings {
        state.access.unlock(Target::settings(), now_ms());
    }
}
fn policy(owner: &Runtime) -> Policy {
    policy_settings(&owner.settings())
}
/// Connection-accounting mode for a verified Sports candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SportsViewingKind {
    /// A live input may share an existing provider stream.
    Live,
    /// Start-over and replay reserve an independent archive input.
    Archive,
}

/// Which areas the configured parental PIN scope protects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPinScope {
    /// Only explicitly blocked content (plus strict parental/playlist admin rules).
    BlockedContent,
    /// Blocked content and ordinary settings / guide management screens.
    BlockedContentAndSettings,
}

impl SettingsPinScope {
    /// Reads the configured PIN scope from `settings`.
    pub fn from_settings(settings: &iptv_settings::Settings) -> Self {
        if policy_settings(settings).settings {
            Self::BlockedContentAndSettings
        } else {
            Self::BlockedContent
        }
    }
}

/// Which settings authorization policy an action requires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsGuard<'a> {
    /// Ordinary settings and guide-management actions: requires a settings grant
    /// only when [`SettingsPinScope::BlockedContentAndSettings`] is active.
    SettingsArea,
    /// Playlist / credential-locked actions: requires a settings grant whenever
    /// a PIN is configured, regardless of [`SettingsPinScope`].
    ConfiguredPin,
    /// Editing setting `key`: stricter for `parental.*` keys (always requires a
    /// configured PIN and active settings grant) and requires a configured PIN
    /// and active settings grant when [`SettingsPinScope::BlockedContentAndSettings`]
    /// is active.
    SettingEdit(&'a str),
}

impl SettingsGuard<'_> {
    fn evaluate(
        self,
        scope: impl FnOnce() -> SettingsPinScope,
        has_pin: impl FnOnce() -> bool,
        settings_allowed: impl FnOnce() -> bool,
    ) -> bool {
        match self {
            Self::SettingsArea => {
                scope() == SettingsPinScope::BlockedContentAndSettings && !settings_allowed()
            }
            Self::ConfiguredPin => has_pin() && !settings_allowed(),
            Self::SettingEdit(key) => {
                (key.starts_with("parental.")
                    || scope() == SettingsPinScope::BlockedContentAndSettings)
                    && (!has_pin() || !settings_allowed())
            }
        }
    }

    /// Evaluates this guard against a typed scope, PIN presence, and live
    /// settings grant state.
    pub fn requires_pin(
        self,
        scope: SettingsPinScope,
        has_pin: bool,
        settings_allowed: bool,
    ) -> bool {
        self.evaluate(|| scope, || has_pin, || settings_allowed)
    }
}

impl Runtime {
    /// Enables the protection switch for a content kind using the ordinary
    /// settings-write grant and persistence. Settings has no content switch.
    ///
    /// # Errors
    /// Returns the settings-write error if the current grant or storage disallows the write.
    pub fn parental_enable_protection(
        self: &Rc<Self>,
        kind: ContentKind,
    ) -> Result<(), crate::model::SaveError> {
        use iptv_settings::{Value, keys};

        let key = match kind {
            ContentKind::Live | ContentKind::Group => keys::PARENTAL_LIVE_ENABLED,
            ContentKind::Movie
            | ContentKind::Series
            | ContentKind::Episode
            | ContentKind::VodCategory => keys::PARENTAL_VOD_ENABLED,
            ContentKind::Settings => return Ok(()),
        };
        self.set_setting(key.as_str(), Value::Bool(true))
    }

    /// Refresh public policy metadata without returning any credential verifier.
    pub async fn parental_refresh(&self) -> Result<(), Error> {
        let services = self.services();
        let snapshot = services
            .parental()
            .catalog()
            .await
            .map_err(|_| Error::Storage)?;
        if !services.is_current() {
            return Err(Error::OwnerClosed);
        }
        let mut state = self.parental.borrow_mut();
        state.has_pin = snapshot.has_pin;
        state.ready = true;
        let blocked: BTreeSet<_> = snapshot.blocked.into_iter().collect();
        let mut ancestry = snapshot.ancestry;
        for parents in ancestry.values_mut() {
            parents.sort_unstable();
            parents.dedup();
        }
        // Targeted reads cache empty parent lists; full membership reads omit
        // them. Neither cache population nor SQL row order changes authority.
        let ancestry_changed = if state.complete {
            state
                .ancestry
                .iter()
                .filter(|(_, parents)| !parents.is_empty())
                .ne(ancestry.iter())
        } else {
            state.ancestry.iter().any(|(target, parents)| {
                ancestry
                    .get(target)
                    .map_or(!parents.is_empty(), |current| current != parents)
            })
        };
        if state.blocked != blocked || ancestry_changed {
            state.policy_revision.fetch_add(1, Ordering::SeqCst);
        }
        state.complete = true;
        state.blocked = blocked;
        state.ancestry = ancestry;
        state.names = snapshot.names;
        apply_policy(&mut state, policy(self));
        Ok(())
    }
    /// Update authorization for a bounded set of content identities. The full
    /// catalog snapshot is reserved for boot, catalog changes and management.
    pub(crate) async fn parental_refresh_targets(&self, targets: Vec<Target>) -> Result<(), Error> {
        self.refresh_targets(targets, None).await.map(|_| ())
    }

    async fn refresh_targets(
        &self,
        targets: Vec<Target>,
        guide_channel: Option<Target>,
    ) -> Result<bool, Error> {
        let services = self.services();
        let result = services
            .parental()
            .targets(targets, guide_channel)
            .await
            .map_err(|_| Error::Storage)?;
        if !services.is_current() {
            return Err(Error::OwnerClosed);
        }
        let mut state = self.parental.borrow_mut();
        state.has_pin = result.has_pin;
        state.ready = true;
        let mut changed = false;
        for entry in result.entries {
            let target = entry.target;
            let parents = entry.parents;
            let blocked = entry.blocked;
            let known_target = state.complete || state.ancestry.contains_key(&target);
            changed |= state
                .ancestry
                .get(&target)
                .map_or(state.complete && !parents.is_empty(), |previous| {
                    previous != &parents
                });
            // Absence from a partial cache says nothing about a new identity.
            // Previously resolved parents, including allowed ones, are known.
            for (candidate, blocked) in blocked {
                let known = known_target
                    || state.blocked.contains(&candidate)
                    || state.ancestry.contains_key(&candidate)
                    || state
                        .ancestry
                        .values()
                        .any(|parents| parents.contains(&candidate));
                changed |= known && state.blocked.contains(&candidate) != blocked;
                if blocked {
                    state.blocked.insert(candidate);
                } else {
                    state.blocked.remove(&candidate);
                }
            }
            state.ancestry.insert(target, parents);
        }
        if changed {
            state.policy_revision.fetch_add(1, Ordering::SeqCst);
        }
        apply_policy(&mut state, policy(self));
        Ok(result.guide_blocked)
    }
    pub(crate) fn parental_policy_changed(&self) {
        apply_policy(&mut self.parental.borrow_mut(), policy(self));
    }
    pub fn parental_has_pin(&self) -> bool {
        self.parental.borrow().has_pin
    }
    pub fn parental_is_ready(&self) -> bool {
        self.parental.borrow().ready
    }
    pub fn parental_allowed(&self, target: &Target) -> bool {
        let mut state = self.parental.borrow_mut();
        apply_policy(&mut state, policy(self));
        let settings = target.kind == ContentKind::Settings;
        if !state.ready {
            return false;
        }
        if settings {
            return !state.has_pin || state.access.granted(target, now_ms());
        }
        if !state.access.policy.protects(target.kind) {
            return true;
        }
        if !state.complete && !state.ancestry.contains_key(target) {
            return false;
        }
        let blocked = state.blocked.contains(target)
            || state.ancestry.get(target).is_some_and(|parents| {
                parents
                    .iter()
                    .any(|p| state.blocked.contains(p) && !state.granted_for(target, p, now_ms()))
            });
        !blocked || state.access.granted(target, now_ms())
    }
    /// Fetch ancestry from durable provider membership before accepting a known
    /// content ID. Passing a URL or omitting a category cannot bypass this gate.
    pub async fn parental_check(&self, target: &Target) -> Result<(), Error> {
        self.parental_refresh_targets(vec![target.clone()]).await?;
        if self.parental_allowed(target) {
            Ok(())
        } else {
            Err(Error::Locked)
        }
    }
    /// Checks durable guide blocks and parental access in one read for playback.
    pub async fn live_channel_allowed(
        &self,
        source: SourceId,
        channel: String,
    ) -> Result<bool, Error> {
        let target = Target::live(source.0, channel);
        let blocked = self
            .refresh_targets(vec![target.clone()], Some(target.clone()))
            .await?;
        Ok(!blocked && self.parental_allowed(&target))
    }

    /// Verifies `pin` asynchronously for `target` without activating the grant.
    /// The returned [`VerifiedGrant`] is bound to `target`, the lock epoch and
    /// the policy revision so the caller can validate its window and prompt
    /// generation before synchronously activating it with
    /// [`Runtime::parental_grant`]. Failed attempts are still accounted durably
    /// on the store worker even if the caller later discards the result.
    pub async fn parental_verify_pin(
        &self,
        target: Target,
        pin: Pin,
    ) -> Result<VerifiedGrant, Error> {
        self.parental_refresh_targets(vec![target.clone()]).await?;
        let services = self.services();
        let now = (now_ms() / 1000) as i64;
        let is_settings = target.kind == ContentKind::Settings;
        let (epoch, expected_epoch, settings_epoch, expected_settings_epoch, policy_revision) = {
            let mut state = self.parental.borrow_mut();
            apply_policy(&mut state, policy(self));
            let epoch = state.epoch.clone();
            let expected_epoch = epoch.load(Ordering::SeqCst);
            let settings_epoch = state.settings_epoch.clone();
            let expected_settings_epoch = settings_epoch.load(Ordering::SeqCst);
            let policy_revision = state.policy_revision.load(Ordering::SeqCst);
            (
                epoch,
                expected_epoch,
                settings_epoch,
                expected_settings_epoch,
                policy_revision,
            )
        };
        let verify_epoch = if is_settings {
            settings_epoch.clone()
        } else {
            epoch.clone()
        };
        let verify_expected = if is_settings {
            expected_settings_epoch
        } else {
            expected_epoch
        };
        services
            .parental()
            .verify_pin(pin, verify_epoch, verify_expected, now)
            .await?;
        if !services.is_current() {
            return Err(Error::OwnerClosed);
        }
        let mut state = self.parental.borrow_mut();
        apply_policy(&mut state, policy(self));
        let epoch_moved = state.epoch.load(Ordering::SeqCst) != expected_epoch
            || (is_settings
                && state.settings_epoch.load(Ordering::SeqCst) != expected_settings_epoch);
        if epoch_moved || state.policy_revision.load(Ordering::SeqCst) != policy_revision {
            return Err(Error::Locked);
        }
        Ok(VerifiedGrant::new(
            target,
            expected_epoch,
            expected_settings_epoch,
            policy_revision,
        ))
    }

    /// Synchronously activates a [`VerifiedGrant`] if the runtime is still
    /// current and neither the relevant lock epoch nor the policy revision
    /// moved since verification began.
    pub fn parental_grant(&self, grant: VerifiedGrant) -> Result<(), Error> {
        if !self.services().is_current() {
            return Err(Error::OwnerClosed);
        }
        let mut state = self.parental.borrow_mut();
        apply_policy(&mut state, policy(self));
        let is_settings = grant.target.kind == ContentKind::Settings;
        let epoch_moved = state.epoch.load(Ordering::SeqCst) != grant.epoch
            || (is_settings && state.settings_epoch.load(Ordering::SeqCst) != grant.settings_epoch);
        if epoch_moved || state.policy_revision.load(Ordering::SeqCst) != grant.policy_revision {
            return Err(Error::Locked);
        }
        state.access.unlock(grant.target, now_ms());
        Ok(())
    }

    /// Synchronously checks parental admission, reserves viewing capacity on
    /// `surface` for `(source, channel_key)`, and only when both succeed
    /// activates `grant` (if supplied) and leaves `leaving` (if different from
    /// `target`).
    ///
    /// On [`ViewingAdmission::ParentalRequired`] or
    /// [`ViewingAdmission::CapacityFull`], neither the prior channel's parental
    /// unlock nor existing capacity reservations are disturbed.
    pub fn admit_and_reserve_viewing(
        &self,
        surface: usize,
        source: Option<(iptv_library::SourceId, &str)>,
        live: bool,
        target: Option<&Target>,
        leaving: Option<&Target>,
        grant: Option<VerifiedGrant>,
    ) -> ViewingAdmission {
        let verified = if let Some(target) = target {
            if let Some(grant) = grant {
                if grant.target() == target && self.grant_is_current(&grant) {
                    Some(grant)
                } else if self.parental_allowed(target) {
                    None
                } else {
                    return ViewingAdmission::ParentalRequired(target.clone());
                }
            } else if !self.parental_allowed(target) {
                return ViewingAdmission::ParentalRequired(target.clone());
            } else {
                None
            }
        } else {
            None
        };

        if let Some((source_id, channel_key)) = source {
            let reserved = if live {
                self.reserve_live_viewing(surface, source_id, channel_key)
            } else {
                self.reserve_viewing(surface, source_id)
            };
            if !reserved {
                return ViewingAdmission::CapacityFull;
            }
        }

        if let Some(grant) = verified
            && self.parental_grant(grant).is_err()
            && let Some(target) = target
        {
            if source.is_some() {
                self.release_viewing(surface);
            }
            return ViewingAdmission::ParentalRequired(target.clone());
        }
        if let Some(old) = leaving
            && Some(old) != target
        {
            self.parental_content_left(old);
        }
        if live
            && let Some(target) = target
            && !self.parental_is_blocked(target)
        {
            self.parental_unblocked_channel_played();
        }
        ViewingAdmission::Admitted
    }

    /// Reserves transport for a Sports candidate without activating its PIN
    /// grant or retiring the previous content's authorization. The caller
    /// commits the verified grant after final airing validation.
    pub fn reserve_sports_viewing(
        &self,
        surface: usize,
        source: iptv_library::SourceId,
        key: &str,
        kind: SportsViewingKind,
        grant: Option<&VerifiedGrant>,
    ) -> ViewingAdmission {
        let target = Target::live(source.0, key);
        if !grant.is_some_and(|grant| grant.target() == &target && self.grant_is_current(grant))
            && !self.parental_allowed(&target)
        {
            return ViewingAdmission::ParentalRequired(target);
        }
        let reserved = match kind {
            SportsViewingKind::Live => self.reserve_live_viewing(surface, source, key),
            SportsViewingKind::Archive => self.reserve_viewing(surface, source),
        };
        if reserved {
            ViewingAdmission::Admitted
        } else {
            ViewingAdmission::CapacityFull
        }
    }

    fn grant_is_current(&self, grant: &VerifiedGrant) -> bool {
        if !self.services().is_current() {
            return false;
        }
        let mut state = self.parental.borrow_mut();
        apply_policy(&mut state, policy(self));
        let is_settings = grant.target.kind == ContentKind::Settings;
        let epoch_moved = state.epoch.load(Ordering::SeqCst) != grant.epoch
            || (is_settings && state.settings_epoch.load(Ordering::SeqCst) != grant.settings_epoch);
        !epoch_moved && state.policy_revision.load(Ordering::SeqCst) == grant.policy_revision
    }

    pub async fn parental_authorize(&self, target: Target, pin: Pin) -> Result<(), Error> {
        let grant = self.parental_verify_pin(target, pin).await?;
        self.parental_grant(grant)
    }

    /// Commits a PIN setup or change durably and revokes all prior grants,
    /// returning the recovery code and a pending settings [`VerifiedGrant`]
    /// without unlocking settings yet.
    pub async fn parental_commit_change_pin(
        &self,
        old: Option<Pin>,
        new: Pin,
    ) -> Result<CommittedCredential, Error> {
        let services = self.services();
        let epoch = self.parental.borrow().epoch.clone();
        let now = (now_ms() / 1000) as i64;
        let result = services.parental().change_pin(old, new, epoch, now).await?;
        if !services.is_current() {
            return Err(Error::OwnerClosed);
        }
        self.parental_lock();
        let (committed_epoch, committed_settings_epoch, committed_policy_revision) = {
            let mut state = self.parental.borrow_mut();
            apply_policy(&mut state, policy(self));
            (
                state.epoch.load(Ordering::SeqCst),
                state.settings_epoch.load(Ordering::SeqCst),
                state.policy_revision.load(Ordering::SeqCst),
            )
        };
        self.parental_refresh().await?;
        Ok(CommittedCredential::new(
            result,
            VerifiedGrant::new(
                Target::settings(),
                committed_epoch,
                committed_settings_epoch,
                committed_policy_revision,
            ),
        ))
    }

    /// First setup needs no old PIN. Existing credentials can only be replaced
    /// after a verified old PIN; lockout accounting is shared with unlocks.
    pub async fn parental_change_pin(
        &self,
        old: Option<Pin>,
        new: Pin,
    ) -> Result<Zeroizing<String>, Error> {
        let committed = self.parental_commit_change_pin(old, new).await?;
        let (result, grant) = committed.into_parts();
        self.parental_grant(grant)?;
        Ok(result)
    }

    /// Commits a PIN recovery durably, rotates the recovery code and revokes
    /// every previous grant, returning the new recovery code and a pending
    /// settings [`VerifiedGrant`] without unlocking settings yet.
    pub async fn parental_commit_recover_pin(
        &self,
        recovery: Zeroizing<String>,
        new: Pin,
    ) -> Result<CommittedCredential, Error> {
        let services = self.services();
        let epoch = self.parental.borrow().epoch.clone();
        let now = (now_ms() / 1000) as i64;
        let result = services
            .parental()
            .recover_pin(recovery, new, epoch, now)
            .await?;
        if !services.is_current() {
            return Err(Error::OwnerClosed);
        }
        self.parental_lock();
        let (committed_epoch, committed_settings_epoch, committed_policy_revision) = {
            let mut state = self.parental.borrow_mut();
            apply_policy(&mut state, policy(self));
            (
                state.epoch.load(Ordering::SeqCst),
                state.settings_epoch.load(Ordering::SeqCst),
                state.policy_revision.load(Ordering::SeqCst),
            )
        };
        self.parental_refresh().await?;
        Ok(CommittedCredential::new(
            result,
            VerifiedGrant::new(
                Target::settings(),
                committed_epoch,
                committed_settings_epoch,
                committed_policy_revision,
            ),
        ))
    }

    /// Recovery replaces the PIN, rotates the recovery code and revokes every
    /// previous grant. It never removes protection without a replacement PIN.
    pub async fn parental_recover_pin(
        &self,
        recovery: Zeroizing<String>,
        new: Pin,
    ) -> Result<Zeroizing<String>, Error> {
        let committed = self.parental_commit_recover_pin(recovery, new).await?;
        let (result, grant) = committed.into_parts();
        self.parental_grant(grant)?;
        Ok(result)
    }
    pub fn parental_content_left(&self, target: &Target) {
        let mut state = self.parental.borrow_mut();
        state.access.content_left(target);
        state.clear_transferred_groups(target);
        state.epoch.fetch_add(1, Ordering::SeqCst);
    }
    pub fn parental_content_closed(&self) {
        self.clear_per_use_grants(None);
    }
    pub fn parental_backgrounded(&self) {
        self.clear_per_use_grants(None);
    }
    /// Keeps per-use authorization for the same live subject during an
    /// external handoff, revoking all other per-use grants.
    pub fn parental_content_transferred(&self, target: &Target) {
        self.clear_per_use_grants(Some(target));
    }
    /// Revokes the transferred per-use grant when external playback ends.
    pub fn parental_end_transfer(&self, target: &Target) {
        let mut state = self.parental.borrow_mut();
        if state.access.policy.window == UnlockWindow::EveryTime {
            let had_groups = state.clear_transferred_groups(target);
            if had_groups || state.access.granted(target, now_ms()) {
                state.access.content_left(target);
                state.epoch.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
    fn clear_per_use_grants(&self, preserve: Option<&Target>) {
        let mut state = self.parental.borrow_mut();
        if state.access.policy.window != UnlockWindow::EveryTime {
            return;
        }
        let now = now_ms();
        let preserve = preserve.filter(|target| target.kind == ContentKind::Live);
        let keep = preserve.filter(|target| state.access.granted(target, now));
        let groups = preserve
            .filter(|_| keep.is_none())
            .and_then(|target| state.transfer_groups(target, now));
        state.lock();
        state.transferred_groups = groups;
        if let Some(target) = keep {
            state.access.unlock(target.clone(), now);
        }
        drop(state);
        self.end_locked_sync();
    }
    pub(crate) fn parental_snapshot(&self) -> Snapshot {
        let mut state = self.parental.borrow_mut();
        apply_policy(&mut state, policy(self));
        Snapshot {
            access: state.access.clone(),
            transferred_groups: state.transferred_groups.clone(),
            epoch: state.epoch.clone(),
            at: state.epoch.load(Ordering::SeqCst),
            settings_epoch: state.settings_epoch.clone(),
            settings_at: state.settings_epoch.load(Ordering::SeqCst),
            policy_revision: state.policy_revision.clone(),
            policy_at: state.policy_revision.load(Ordering::SeqCst),
        }
    }
    pub fn parental_explicitly_blocked(&self, target: &Target) -> bool {
        self.parental.borrow().blocked.contains(target)
    }

    // A synced block can predate local PIN setup. Ordinary settings access
    // without a PIN does not grant authority over that group.
    fn custom_group_grant_missing(&self) -> bool {
        !self.parental_has_pin() || !self.parental_settings_allowed()
    }

    /// Whether opening this playlist's custom groups needs a settings PIN.
    pub fn custom_groups_open_requires_pin(&self, source: SourceId) -> bool {
        self.custom_group_grant_missing()
            && self
                .parental
                .borrow()
                .blocked
                .iter()
                .any(|target| target.source == source.0 && target.is_custom_group())
    }

    /// Whether removing members or deleting this group needs a settings PIN.
    /// The writer independently checks the stored block and grant at commit.
    pub fn custom_group_edit_requires_pin(&self, source: SourceId, group: CustomGroupId) -> bool {
        self.parental_explicitly_blocked(&Target::custom_group(source.0, group.0))
            && self.custom_group_grant_missing()
    }

    pub fn parental_is_blocked(&self, target: &Target) -> bool {
        let state = self.parental.borrow();
        state.blocked.contains(target)
            || state
                .ancestry
                .get(target)
                .is_some_and(|a| a.iter().any(|p| state.blocked.contains(p)))
    }
    pub fn parental_lock(&self) {
        self.parental.borrow_mut().lock();
        self.end_locked_sync();
    }
    /// Revokes only administrative settings grants, leaving other windows'
    /// content grants and playback authorizations intact.
    pub fn parental_lock_settings(&self) {
        {
            let mut state = self.parental.borrow_mut();
            state.settings_epoch.fetch_add(1, Ordering::SeqCst);
            state.access.lock_settings();
        }
        self.end_locked_sync();
    }
    pub fn parental_unblocked_channel_played(&self) {
        if matches!(
            self.parental.borrow().access.policy.window,
            UnlockWindow::EveryTime | UnlockWindow::UntilUnblockedChannel
        ) {
            self.parental_lock();
        }
    }
    /// Strict administrative authority for parental configuration, backup and
    /// protected membership edits. Ordinary settings only request this grant
    /// when `parental.require_pin_for` includes settings.
    pub fn parental_settings_allowed(&self) -> bool {
        self.parental_allowed(&Target::settings())
    }

    /// Returns the configured [`SettingsPinScope`] from live settings.
    pub fn parental_pin_scope(&self) -> SettingsPinScope {
        SettingsPinScope::from_settings(&self.settings())
    }

    /// Evaluates a typed [`SettingsGuard`] against the live PIN scope,
    /// credential presence, and active settings grant.
    pub fn parental_settings_guard(&self, guard: SettingsGuard<'_>) -> bool {
        guard.evaluate(
            || self.parental_pin_scope(),
            || self.parental_has_pin(),
            || self.parental_settings_allowed(),
        )
    }
    pub async fn parental_set_blocked(&self, target: Target, blocked: bool) -> Result<(), Error> {
        self.parental_refresh().await?;
        if !self.parental_has_pin() {
            return Err(Error::NoPin);
        }
        if !self.parental_settings_allowed() {
            return Err(Error::Locked);
        }
        let access = self.parental_snapshot();
        access.policy_revision.fetch_add(1, Ordering::SeqCst);
        self.services()
            .parental()
            .set_blocked(target, blocked, access)
            .await
            .map_err(|_| Error::Storage)?;
        self.parental_refresh().await
    }
    pub fn parental_name(&self, target: &Target) -> Option<String> {
        self.parental.borrow().names.get(target).cloned()
    }
    pub fn parental_blocked_targets(&self) -> Vec<Target> {
        self.parental.borrow().blocked.iter().cloned().collect()
    }
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::*;
    use crate::error::AdapterError as StoreError;
    use crate::store_service::ParentalRepo;
    use iptv_store_sqlite::Store;

    #[test]
    fn protection_setting_uses_the_current_grant_and_writable_settings() {
        use crate::model::SaveError;
        use iptv_settings::{Target as Scope, Value, keys};

        let directory = tempfile::tempdir().unwrap();
        // A directory where the settings file belongs deterministically
        // exercises read-only settings without permission or worker races.
        let settings_path = directory.path().join(crate::settings::FILE);
        std::fs::create_dir(&settings_path).unwrap();
        let owner = Rc::new(Runtime::new(crate::Ports::new(
            directory.path().to_owned(),
            |_| Ok(iptv_store_sqlite::DatabaseKey::from_bytes([0x31; 32])),
        )));
        owner.bind_tasks(drop, |_| Box::pin(std::future::pending()));
        owner.load_settings();
        let before = owner.settings();
        assert!(matches!(
            owner.parental_enable_protection(ContentKind::Live),
            Err(SaveError::ParentalLocked)
        ));
        {
            let mut state = owner.parental.borrow_mut();
            state.ready = true;
            state.has_pin = true;
            state.access.unlock(Target::settings(), now_ms());
        }
        assert!(matches!(
            owner.parental_enable_protection(ContentKind::Movie),
            Err(SaveError::Storage(std::io::ErrorKind::InvalidInput))
        ));
        assert!(Arc::ptr_eq(&before, &owner.settings()));
        std::fs::remove_dir(&settings_path).unwrap();
        owner.load_settings();

        for (kind, expected) in [
            (ContentKind::Live, (true, false)),
            (ContentKind::Group, (true, false)),
            (ContentKind::Movie, (false, true)),
            (ContentKind::Series, (false, true)),
            (ContentKind::Episode, (false, true)),
            (ContentKind::VodCategory, (false, true)),
            (ContentKind::Settings, (false, false)),
        ] {
            for flag in [keys::PARENTAL_LIVE_ENABLED, keys::PARENTAL_VOD_ENABLED] {
                owner
                    .set_setting(flag.as_str(), Value::Bool(false))
                    .unwrap();
            }
            owner.parental_enable_protection(kind).unwrap();
            let settings = owner.settings();
            assert_eq!(
                (
                    settings.bool(keys::PARENTAL_LIVE_ENABLED, &Scope::Global),
                    settings.bool(keys::PARENTAL_VOD_ENABLED, &Scope::Global),
                ),
                expected,
                "{kind:?}"
            );
            assert!(owner.parental_settings_allowed());
        }
        assert!(owner.drain_services());
    }

    fn native_allowed(
        store: &Store,
        target: &Target,
        snapshot: &Snapshot,
    ) -> Result<bool, StoreError> {
        ParentalRepo::native_allowed(store, target, snapshot)
    }

    fn replace_pin(
        store: &mut Store,
        pin: &Pin,
        entropy: crate::ports::Entropy,
    ) -> Result<Zeroizing<String>, Error> {
        ParentalRepo::replace_pin(store, pin, entropy)
    }

    fn verify(store: &mut Store, secret: &[u8], recovery: bool, now: i64) -> Result<(), Error> {
        ParentalRepo::verify(store, secret, recovery, now)
    }

    fn require_admin(store: &Store, snapshot: &Snapshot) -> Result<(), StoreError> {
        ParentalRepo::require_admin(store, snapshot)
    }

    #[test]
    fn external_transfer_keeps_only_the_existing_per_use_grant() {
        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(crate::Ports::new(directory.path().to_owned(), |_| {
            Ok(iptv_store_sqlite::DatabaseKey::from_bytes([0x31; 32]))
        }));
        let channel = Target::live(1, "synthetic-channel");
        let other = Target::live(1, "synthetic-other");
        {
            let mut state = owner.parental.borrow_mut();
            state.access.policy.window = UnlockWindow::EveryTime;
            state.access.unlock(channel.clone(), now_ms());
            state.access.unlock(other.clone(), now_ms());
            state.access.unlock(Target::settings(), now_ms());
        }

        owner.set_foreground_for_external(false, Some(&channel));
        owner.parental_content_transferred(&channel);
        {
            let state = owner.parental.borrow();
            assert!(state.access.granted(&channel, now_ms()));
            assert!(!state.access.granted(&other, now_ms()));
            assert!(!state.access.granted(&Target::settings(), now_ms()));
        }

        owner.parental_end_transfer(&channel);
        owner.parental_content_transferred(&channel);
        assert!(!owner.parental.borrow().access.granted(&channel, now_ms()));
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            access: Access::default(),
            transferred_groups: None,
            epoch: Arc::new(AtomicU64::new(0)),
            at: 0,
            settings_epoch: Arc::new(AtomicU64::new(0)),
            settings_at: 0,
            policy_revision: Arc::new(AtomicU64::new(0)),
            policy_at: 0,
        }
    }

    #[test]
    fn final_inspection_fence_only_needs_live_grants_when_the_result_used_them() {
        let target = Target::live(1, "synthetic-channel");
        let mut authority = snapshot();
        authority.access.policy.live = true;
        authority.access.unlock(target.clone(), now_ms());
        assert!(authority.inspection_current(std::slice::from_ref(&target)));
        authority.epoch.fetch_add(1, Ordering::SeqCst);
        assert!(!authority.inspection_current(std::slice::from_ref(&target)));
        assert!(
            authority.inspection_current(&[]),
            "unblocked results survive unrelated zapping"
        );
        authority.policy_revision.fetch_add(1, Ordering::SeqCst);
        assert!(
            !authority.inspection_current(&[]),
            "policy/block changes invalidate publication"
        );
        let mut expired = snapshot();
        expired.access.policy.window = UnlockWindow::Minutes(10);
        expired
            .access
            .unlock(target.clone(), now_ms().saturating_sub(600_000));
        assert!(!expired.inspection_current(&[target]));
    }

    #[test]
    fn queued_native_admission_distinguishes_grant_revocation_from_unprotected_zapping() {
        let mut store = iptv_store_sqlite::Store::open_in_memory().unwrap();
        let source = store
            .add_source(&iptv_providers::model::Source {
                name: "Synthetic authority fixture".into(),
                config: iptv_providers::model::SourceConfig::M3u(
                    iptv_providers::model::M3uSourceConfig {
                        location: iptv_providers::SecretUrl::new(
                            "https://source.example.test/generated.m3u",
                        ),
                        user_agent: None,
                        referrer: None,
                        origin: None,
                    },
                ),
            })
            .unwrap();
        let target = Target::live(source.0, "synthetic-blocked");
        store.set_parental_blocked(&target, true).unwrap();
        let mut authority = snapshot();
        authority.access.policy.live = true;
        authority.access.unlock(target.clone(), now_ms());
        assert!(native_allowed(&store, &target, &authority).unwrap());
        authority.epoch.fetch_add(1, Ordering::SeqCst);
        assert!(!native_allowed(&store, &target, &authority).unwrap());
        assert!(
            native_allowed(
                &store,
                &Target::live(source.0, "synthetic-unblocked"),
                &authority
            )
            .unwrap()
        );
        authority.access.policy.live = false;
        assert!(native_allowed(&store, &target, &authority).unwrap());
        authority.policy_revision.fetch_add(1, Ordering::SeqCst);
        assert!(!native_allowed(&store, &target, &authority).unwrap());
    }

    #[test]
    fn administrative_worker_gate_rejects_expired_and_revoked_snapshots() {
        let mut store = iptv_store_sqlite::Store::open_in_memory().unwrap();
        replace_pin(
            &mut store,
            &Pin::parse("2468").unwrap(),
            crate::native::entropy,
        )
        .unwrap();
        let mut snapshot = snapshot();
        snapshot.access.policy.window = UnlockWindow::Minutes(10);
        snapshot.access.unlock(Target::settings(), 0);
        assert!(require_admin(&store, &snapshot).is_err());
        snapshot.access.unlock(Target::settings(), now_ms());
        assert!(require_admin(&store, &snapshot).is_ok());
        snapshot.epoch.fetch_add(1, Ordering::SeqCst);
        assert!(require_admin(&store, &snapshot).is_err());
    }
    #[test]
    fn salted_verifiers_rotation_recovery_and_durable_lockout() {
        let mut store = iptv_store_sqlite::Store::open_in_memory().unwrap();
        let pin = Pin::parse("2468").unwrap();
        let code = replace_pin(&mut store, &pin, crate::native::entropy).unwrap();
        let original = store.parental_credential().unwrap().unwrap();
        assert_ne!(original.verifier.as_slice(), pin.bytes());
        assert_eq!(format!("{original:?}"), "ParentalCredential(***)");
        assert!(verify(&mut store, b"2468", false, 100).is_ok());
        assert_eq!(
            verify(&mut store, b"1357", false, 101),
            Err(Error::Incorrect)
        );
        assert_eq!(store.parental_credential().unwrap().unwrap().failures, 1);
        for _ in 1..5 {
            assert_eq!(
                verify(&mut store, b"1357", false, 101),
                Err(Error::Incorrect)
            );
        }
        assert_eq!(
            verify(&mut store, b"2468", false, 102),
            Err(Error::RetryAfter(29))
        );
        assert!(verify(&mut store, code.as_bytes(), true, 131).is_ok());
        let new_code = replace_pin(
            &mut store,
            &Pin::parse("8642").unwrap(),
            crate::native::entropy,
        )
        .unwrap();
        let changed = store.parental_credential().unwrap().unwrap();
        assert_ne!(original.salt, changed.salt);
        assert_ne!(*code, *new_code);
        assert_eq!(
            verify(&mut store, b"2468", false, 132),
            Err(Error::Incorrect)
        );
        assert_eq!(
            verify(&mut store, code.as_bytes(), true, 132),
            Err(Error::Incorrect)
        );
        assert!(verify(&mut store, b"8642", false, 132).is_ok());
        assert_eq!(store.parental_credential().unwrap().unwrap().failures, 0);
    }
}

#[cfg(all(test, feature = "native"))]
mod source_tests {
    use super::*;
    use crate::imports::{self, Job, Purpose};
    use iptv_providers::{
        SecretUrl,
        model::{M3uSourceConfig, Source, SourceConfig},
    };
    fn source(path: &str) -> Source {
        Source {
            name: "Generated source".into(),
            config: SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new(format!("https://example.invalid/{path}.m3u")),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        }
    }
    fn stage(services: &crate::store_service::Services) -> iptv_store_sqlite::CatalogStage {
        let mut stage =
            iptv_store_sqlite::CatalogStage::create_in_with(services.directory(), |path| {
                let path = path.to_owned();
                services.blocking(move |store| store.open_staging_connection(&path))
            })
            .unwrap();
        iptv_import::CatalogSink::finish(&mut stage).unwrap();
        stage
    }
    async fn save(
        services: &crate::store_service::Services,
        job: &Job,
        snapshot: &Snapshot,
    ) -> Result<
        (
            iptv_store_sqlite::SourceId,
            iptv_store_sqlite::CatalogCounts,
            Vec<iptv_store_sqlite::GuideSource>,
        ),
        imports::PublicationError,
    > {
        let worker = services.clone();
        let job = job.clone();
        let snapshot = snapshot.clone();
        services
            .spawn_blocking(move || {
                let publication = imports::Publication::capture(
                    &worker,
                    &job,
                    &iptv_import::CancelToken::new(),
                    &snapshot,
                    None,
                )?;
                imports::save(&worker, &job, &catalog(), &[], stage(&worker), &publication)
                    .map(|(id, counts, guides, _)| (id, counts, guides))
            })
            .await
            .unwrap()
    }
    fn catalog() -> iptv_import::Catalog {
        iptv_import::Catalog {
            source: iptv_import::SourceMeta::M3u {
                header: Default::default(),
            },
            groups: vec![],
            channels: vec![],
            vod: vec![],
            series: vec![],
            warnings: vec![],
            warnings_dropped: 0,
            on_demand_failures: vec![],
            stats: Default::default(),
        }
    }
    #[tokio::test(flavor = "current_thread")]
    async fn external_transfer_scopes_all_required_group_grants_to_the_chosen_channel() {
        let directory = tempfile::tempdir().unwrap();
        let owner = std::rc::Rc::new(Runtime::new(crate::Ports::new(
            directory.path().to_owned(),
            |_| Ok(iptv_store_sqlite::DatabaseKey::from_bytes([0x77; 32])),
        )));
        owner.bind_tasks(drop, |_| Box::pin(std::future::pending()));
        owner.start_services();
        let services = owner.services();
        let (authority, sibling, groups) = services.call(|store| {
            let id = store.add_source(&source("generated-group-handoff"))?;
            let mut parsed = iptv_providers::m3u::parse_m3u(concat!(
                "#EXTM3U\n",
                "#EXTINF:-1 group-title=\"Alpha\",Selected channel\nhttps://example.test/selected.ts\n",
                "#EXTINF:-1 group-title=\"Alpha\",Sibling channel\nhttps://example.test/sibling.ts\n",
                "#EXTINF:-1 group-title=\"Beta\",Separate channel\nhttps://example.test/separate.ts\n",
            ));
            let beta = parsed.channels.items[2].groups[0].clone();
            parsed.channels.items[0].groups.push(beta);
            store.replace_catalog(id, &parsed.groups, &parsed.channels.items, &[], &[])?;
            let selected = &parsed.channels.items[0];
            let groups: Vec<_> = selected.groups.iter().map(|group| Target {
                source: id.0,
                kind: ContentKind::Group,
                id: group.as_str().into(),
            }).collect();
            for group in &groups {
                store.set_parental_blocked(group, true)?;
            }
            store.set_guide_group_preference(
                id,
                &groups[0].id,
                iptv_core::organization::GroupPreference::ExternalPlayer(true),
            )?;
            let stored = store.source(id)?.unwrap();
            let authority = iptv_guide::playback::SourceAuthority::new(id.0, stored.incarnation, stored.source.config);
            let sibling = Target::live(id.0, parsed.channels.items[1].id.as_str());
            Ok((authority.resolve(selected), sibling, groups))
        }).await.unwrap();
        let target = Target::live(authority.source(), authority.channel().id.as_str());
        owner.parental_refresh().await.unwrap();
        owner
            .set_setting("parental.live_enabled", iptv_settings::Value::Bool(true))
            .unwrap();
        {
            let mut state = owner.parental.borrow_mut();
            assert_eq!(state.access.policy.window, UnlockWindow::EveryTime);
            state.access.unlock(groups[0].clone(), now_ms());
        }
        assert!(
            owner
                .authorize_external_playback(authority.clone(), groups[0].id.clone())
                .await
                .unwrap()
                .is_none(),
            "both blocked parents must be granted"
        );
        {
            let mut state = owner.parental.borrow_mut();
            state.access.unlock(groups[1].clone(), now_ms());
            state.access.unlock(Target::settings(), now_ms());
        }
        assert!(owner.parental_allowed(&target));
        assert!(owner.parental_allowed(&sibling));
        // Android's chooser takes the app to the background before retiring
        // native playback. The same grants must survive both transitions.
        owner.set_foreground_for_external(false, Some(&target));
        owner.parental_content_transferred(&target);
        assert!(owner.parental_allowed(&target));
        assert!(!owner.parental_allowed(&sibling));
        let snapshot = owner.parental_snapshot();
        {
            let state = owner.parental.borrow();
            assert!(!state.access.granted(&target, now_ms()));
            assert!(!state.access.granted(&Target::settings(), now_ms()));
            assert!(
                groups
                    .iter()
                    .all(|group| !state.access.granted(group, now_ms()))
            );
        }
        assert!(!snapshot.inspection_current(&groups));
        let admitted = owner
            .authorize_external_playback(authority.clone(), groups[0].id.clone())
            .await
            .unwrap()
            .unwrap();
        assert!(admitted.is_current());
        assert!(
            owner
                .external_playback_allowed(authority.clone(), groups[0].id.clone())
                .await
                .unwrap()
        );

        // A new direct block still requires a direct channel unlock, even
        // before this change has been reflected in the UI cache.
        let block = target.clone();
        services
            .call(move |store| store.set_parental_blocked(&block, true))
            .await
            .unwrap();
        assert!(
            owner
                .authorize_external_playback(authority.clone(), groups[0].id.clone())
                .await
                .unwrap()
                .is_none()
        );
        let block = target.clone();
        services
            .call(move |store| store.set_parental_blocked(&block, false))
            .await
            .unwrap();
        owner.parental_end_transfer(&target);
        assert!(!admitted.is_current());
        assert!(!owner.parental_allowed(&target));
        assert!(
            !owner
                .external_playback_allowed(authority, groups[0].id.clone())
                .await
                .unwrap()
        );
        assert!(owner.drain_services());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn external_admission_rejects_committed_blocks_before_cache_refresh() {
        let directory = tempfile::tempdir().unwrap();
        let owner = std::rc::Rc::new(Runtime::new(crate::Ports::new(
            directory.path().to_owned(),
            |_| Ok(iptv_store_sqlite::DatabaseKey::from_bytes([0x79; 32])),
        )));
        owner.bind_tasks(drop, |_| Box::pin(std::future::pending()));
        owner.start_services();
        let services = owner.services();
        let (authority, group) = services
            .call(|store| {
                let id = store.add_source(&source("generated-external-admission"))?;
                let parsed = iptv_providers::m3u::parse_m3u(concat!(
                    "#EXTM3U\n",
                    "#EXTINF:-1 group-title=\"Generated external group\",Generated channel\n",
                    "https://example.test/channel.ts\n",
                ));
                store.replace_catalog(id, &parsed.groups, &parsed.channels.items, &[], &[])?;
                let channel = &parsed.channels.items[0];
                let group = channel.groups[0].as_str().to_owned();
                store.set_guide_group_preference(
                    id,
                    &group,
                    iptv_core::organization::GroupPreference::ExternalPlayer(true),
                )?;
                let stored = store.source(id)?.unwrap();
                let authority = iptv_guide::playback::SourceAuthority::new(
                    id.0,
                    stored.incarnation,
                    stored.source.config,
                );
                Ok((authority.resolve(channel), group))
            })
            .await
            .unwrap();
        let target = Target::live(authority.source(), authority.channel().id.as_str());
        owner.parental_check(&target).await.unwrap();
        owner
            .set_setting("parental.live_enabled", iptv_settings::Value::Bool(true))
            .unwrap();
        let approved = owner
            .authorize_external_playback(authority.clone(), group.clone())
            .await
            .unwrap()
            .unwrap();
        assert!(approved.is_current());

        let block = Target {
            source: target.source,
            kind: ContentKind::Group,
            id: group.clone(),
        };
        // Mirror the policy change's writer and deliberately hold back the
        // separate cache refresh until after checking admission.
        owner
            .parental
            .borrow()
            .policy_revision
            .fetch_add(1, Ordering::SeqCst);
        assert!(!approved.is_current());
        let queued_block = block.clone();
        let pending_block =
            services.call(move |store| store.set_parental_blocked(&queued_block, true));
        assert!(
            owner
                .authorize_external_playback(authority.clone(), group.clone())
                .await
                .unwrap()
                .is_none()
        );
        pending_block.await.unwrap();
        assert!(
            owner.parental_allowed(&target),
            "cache still allows the channel"
        );
        owner.parental.borrow_mut().access.unlock(block, now_ms());
        let granted = owner
            .authorize_external_playback(authority, group)
            .await
            .unwrap()
            .unwrap();
        assert!(granted.is_current());
        owner.parental_lock();
        assert!(!granted.is_current());
        assert!(
            owner.parental_allowed(&target),
            "cache still lacks the committed block"
        );
        assert!(owner.drain_services());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn targeted_checks_keep_unrelated_catalog_memberships_out_of_the_read() {
        let directory = tempfile::tempdir().unwrap();
        let owner = std::rc::Rc::new(Runtime::new(crate::Ports::new(
            directory.path().to_owned(),
            |_| Ok(iptv_store_sqlite::DatabaseKey::from_bytes([0x74; 32])),
        )));
        owner.bind_tasks(drop, |_| Box::pin(std::future::pending()));
        owner.start_services();
        let services = owner.services();
        let (target, group, other) = services
            .call(|store| {
                let id = store.add_source(&source("generated-large-membership"))?;
                let mut playlist = String::from("#EXTM3U\n");
                for number in 0..5000 {
                    playlist.push_str(&format!(
                        "#EXTINF:-1 group-title=\"Generated {}\",Generated channel {number}\nhttps://example.test/{number}.ts\n",
                        number % 100
                    ));
                }
                let parsed = iptv_providers::m3u::parse_m3u(&playlist);
                store.replace_catalog(id, &parsed.groups, &parsed.channels.items, &[], &[])?;
                let group = Target {
                    source: id.0,
                    kind: ContentKind::Group,
                    id: parsed.channels.items[0].groups[0].as_str().into(),
                };
                store.set_parental_blocked(&group, true)?;
                Ok((
                    Target::live(id.0, parsed.channels.items[0].id.as_str()),
                    group,
                    Target::live(id.0, parsed.channels.items[1].id.as_str()),
                ))
            })
            .await
            .unwrap();
        owner.parental_check(&target).await.unwrap();
        assert_eq!(owner.parental.borrow().ancestry.len(), 1);
        assert!(owner.parental.borrow().blocked.contains(&group));
        owner
            .set_setting("parental.live_enabled", iptv_settings::Value::Bool(true))
            .unwrap();
        assert_eq!(owner.parental_check(&target).await, Err(Error::Locked));
        assert!(
            !owner.parental_allowed(&other),
            "unloaded protected identities fail closed"
        );
        let removed = group.clone();
        services
            .call(move |store| store.set_parental_blocked(&removed, false))
            .await
            .unwrap();
        owner.parental_check(&target).await.unwrap();
        assert!(!owner.parental.borrow().blocked.contains(&group));
        assert_eq!(owner.parental.borrow().ancestry.len(), 1);
        owner.parental_refresh().await.unwrap();
        assert_eq!(owner.parental.borrow().ancestry.len(), 5000);
        assert!(owner.parental_allowed(&other));
        assert!(owner.drain_services());
    }
    #[tokio::test(flavor = "current_thread")]
    async fn full_refresh_preserves_authority_after_an_empty_targeted_parent_cache_fill() {
        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(crate::Ports::new(directory.path().to_owned(), |_| {
            Ok(iptv_store_sqlite::DatabaseKey::from_bytes([0x79; 32]))
        }));
        owner.bind_tasks(drop, |_| Box::pin(std::future::pending()));
        owner.start_services();
        let id = owner
            .services()
            .call(|store| store.add_source(&source("generated-empty-parent-cache")))
            .await
            .unwrap();
        owner.parental_refresh().await.unwrap();
        let authority = owner.parental_snapshot();
        owner
            .parental_refresh_targets(vec![Target::live(id.0, "generated-ungrouped")])
            .await
            .unwrap();
        assert!(authority.inspection_current(&[]));
        owner.parental_refresh().await.unwrap();
        assert!(
            authority.inspection_current(&[]),
            "empty parent cache entries are not a policy change"
        );
        assert!(owner.drain_services());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn targeted_refresh_invalidates_changed_known_policy_but_not_new_cache_entries() {
        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(crate::Ports::new(directory.path().to_owned(), |_| {
            Ok(iptv_store_sqlite::DatabaseKey::from_bytes([0x78; 32]))
        }));
        owner.bind_tasks(drop, |_| Box::pin(std::future::pending()));
        owner.start_services();
        let services = owner.services();
        let (id, targets, group) = services.call(|store| {
            let id = store.add_source(&source("generated-policy-refresh"))?;
            let parsed = iptv_providers::m3u::parse_m3u(concat!(
                "#EXTM3U\n",
                "#EXTINF:-1 group-title=\"Generated A\",Generated first\nhttps://example.test/first.ts\n",
                "#EXTINF:-1 group-title=\"Generated A\",Generated second\nhttps://example.test/second.ts\n",
                "#EXTINF:-1 group-title=\"Generated B\",Generated third\nhttps://example.test/third.ts\n",
            ));
            store.replace_catalog(id, &parsed.groups, &parsed.channels.items, &[], &[])?;
            let targets: Vec<_> = parsed.channels.items.iter().map(|channel| Target::live(id.0, channel.id.as_str())).collect();
            let group = Target { source: id.0, kind: ContentKind::Group, id: parsed.channels.items[0].groups[0].as_str().into() };
            Ok((id, targets, group))
        }).await.unwrap();
        let first = owner.parental_snapshot();
        owner
            .parental_refresh_targets(vec![targets[0].clone()])
            .await
            .unwrap();
        assert!(
            first.inspection_current(&[]),
            "first cache fill is not a policy change"
        );

        let parent = group.clone();
        services
            .call(move |store| store.set_parental_blocked(&parent, true))
            .await
            .unwrap();
        owner
            .parental_refresh_targets(vec![targets[1].clone()])
            .await
            .unwrap();
        assert!(
            !first.inspection_current(&[]),
            "a known parent's changed block invalidates even on a new child"
        );

        let before_fill = owner.parental_snapshot();
        owner
            .parental_refresh_targets(vec![targets[2].clone()])
            .await
            .unwrap();
        assert!(
            before_fill.inspection_current(&[]),
            "unrelated new unblocked content remains a cache fill"
        );
        owner.parental_content_left(&targets[2]);
        owner
            .parental_refresh_targets(vec![targets[2].clone()])
            .await
            .unwrap();
        assert!(
            before_fill.inspection_current(&[]),
            "ordinary unblocked zapping does not change policy"
        );

        let direct = targets[2].clone();
        services
            .call(move |store| store.set_parental_blocked(&direct, true))
            .await
            .unwrap();
        owner
            .parental_refresh_targets(vec![targets[2].clone()])
            .await
            .unwrap();
        assert!(
            !before_fill.inspection_current(&[]),
            "a known subject's changed block invalidates publication"
        );

        let before_membership = owner.parental_snapshot();
        let member = iptv_providers::ContentId::from_stored(targets[2].id.clone());
        services
            .call(move |store| {
                let group = store.create_custom_group(id, "Generated additional parent")?;
                assert!(store.add_to_custom_group(group, &member)?);
                Ok(())
            })
            .await
            .unwrap();
        owner
            .parental_refresh_targets(vec![targets[2].clone()])
            .await
            .unwrap();
        assert!(
            !before_membership.inspection_current(&[]),
            "changed known ancestry invalidates publication"
        );
        let stable = owner.parental_snapshot();
        owner
            .parental_refresh_targets(vec![targets[2].clone()])
            .await
            .unwrap();
        assert!(
            stable.inspection_current(&[]),
            "unchanged known metadata does not invalidate"
        );
        assert!(owner.drain_services());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn content_unlocks_cannot_mutate_parental_policy_or_sources_for_any_window() {
        let directory = tempfile::tempdir().unwrap();
        let owner = std::rc::Rc::new(Runtime::new(crate::Ports::new(
            directory.path().to_owned(),
            |_| Ok(iptv_store_sqlite::DatabaseKey::from_bytes([0x73; 32])),
        )));
        owner.bind_tasks(drop, |_| Box::pin(std::future::pending()));
        owner.start_services();
        let services = owner.services();
        let id = services
            .call(|store| store.add_source(&source("generated-admin-boundary")))
            .await
            .unwrap();
        owner
            .parental_change_pin(None, Pin::parse("2468").unwrap())
            .await
            .unwrap();
        let expected = services
            .read(move |store| store.source_incarnation(id))
            .await
            .unwrap();
        for window in [
            "every_time",
            "min_10",
            "min_30",
            "hour_1",
            "hour_2",
            "until_restart",
            "until_unblocked_channel",
        ] {
            owner
                .set_setting(
                    "parental.unlock_window",
                    iptv_settings::Value::Enum(window.into()),
                )
                .unwrap();
            owner.parental_lock();
            owner
                .parental_authorize(
                    Target::live(id.0, "generated-channel"),
                    Pin::parse("2468").unwrap(),
                )
                .await
                .unwrap();
            assert!(!owner.parental_settings_allowed(), "{window}");
            assert!(
                owner
                    .set_setting("parental.live_enabled", iptv_settings::Value::Bool(false))
                    .is_err()
            );
            assert!(
                crate::library::delete_source(&owner, id, expected.clone())
                    .await
                    .is_err()
            );
            assert!(
                owner
                    .parental_set_blocked(Target::live(id.0, "generated-channel"), false)
                    .await
                    .is_err()
            );
            owner
                .parental_authorize(Target::settings(), Pin::parse("2468").unwrap())
                .await
                .unwrap();
            assert!(owner.parental_settings_allowed());
        }
        assert!(owner.drain_services());
    }
    #[tokio::test(flavor = "current_thread")]
    async fn queued_unblock_is_revoked_before_the_writer_executes_it() {
        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(crate::Ports::new(directory.path().to_owned(), |_| {
            Ok(iptv_store_sqlite::DatabaseKey::from_bytes([0x72; 32]))
        }));
        owner.start_services();
        let services = owner.services();
        let id = services
            .call(|store| store.add_source(&source("generated-blocked")))
            .await
            .unwrap();
        owner
            .parental_change_pin(None, Pin::parse("2468").unwrap())
            .await
            .unwrap();
        let target = Target {
            source: id.0,
            kind: ContentKind::Movie,
            id: "generated-protected-title".into(),
        };
        owner
            .parental_set_blocked(target.clone(), true)
            .await
            .unwrap();
        let (started, ready) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel();
        let writer = services.call(move |_| {
            started.send(()).unwrap();
            held.recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            Ok(())
        });
        ready
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        owner.parental.borrow_mut().ready = false;
        let mut unblock = std::pin::pin!(owner.parental_set_blocked(target.clone(), false));
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while !owner.parental_is_ready() {
            tokio::select! {
                result = &mut unblock => panic!("the held writer completed early: {result:?}"),
                _ = tokio::time::sleep(std::time::Duration::from_millis(1)) => {}
            }
            assert!(tokio::time::Instant::now() < deadline);
        }
        // The read lane admitted the request; it is now queued behind the writer.
        owner.parental_lock();
        release.send(()).unwrap();
        writer.await.unwrap();
        assert!(
            unblock.await.is_err(),
            "relocking must revoke a queued unblock"
        );
        assert!(
            services
                .read(move |store| Ok(store.parental_blocks()?.contains(&target)))
                .await
                .unwrap()
        );
        assert!(owner.drain_services());
    }
    #[tokio::test(flavor = "current_thread")]
    async fn native_import_admission_and_commit_bind_configuration_to_admin_authority() {
        let directory = tempfile::tempdir().unwrap();
        let owner = Runtime::new(crate::Ports::new(directory.path().to_owned(), |_| {
            Ok(iptv_store_sqlite::DatabaseKey::from_bytes([0x71; 32]))
        }));
        owner.start_services();
        let services = owner.services();
        let initial = source("generated-original");
        let saved = initial.clone();
        let id = services
            .call(move |store| store.add_source(&saved))
            .await
            .unwrap();
        owner
            .parental_change_pin(None, Pin::parse("2468").unwrap())
            .await
            .unwrap();
        let authorized_before_lock = owner.parental_snapshot();
        owner.parental_lock();
        let locked = owner.parental_snapshot();
        let add = Job {
            source: source("generated-add"),
            epg_url: None,
            stored: None,
            purpose: Purpose::Background,
            edit: false,
        };
        assert!(save(&services, &add, &locked).await.is_err());
        assert!(
            save(&services, &add, &authorized_before_lock)
                .await
                .is_err()
        );
        let forged = Job {
            source: source("generated-replacement"),
            stored: Some(id),
            ..add.clone()
        };
        // Neither a claimed background purpose nor edit=false can launder a
        // different provider into an already authorized source's identity.
        assert!(save(&services, &forged, &locked).await.is_err());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let worker = services.clone();
        let admission = locked.clone();
        services
            .spawn_blocking(move || {
                worker.block_on(imports::pipeline(
                    &worker,
                    forged,
                    &tx,
                    &iptv_import::CancelToken::new(),
                    &iptv_import::CancelToken::new(),
                    &admission,
                    None,
                ))
            })
            .await
            .unwrap();
        assert!(
            matches!(rx.try_recv(),Ok(imports::Msg::Playlist(Err(failure)))
            if failure.kind==iptv_core::add_playlist::FailureKind::Auth)
        );
        assert_eq!(
            services
                .read(|store| Ok(store.sources()?.len()))
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            services
                .read(move |store| Ok(store.source(id)?.unwrap().source.config))
                .await
                .unwrap(),
            initial.config
        );
        // Exact existing configurations continue refreshing after viewing locks.
        let refresh = Job {
            source: initial,
            stored: Some(id),
            purpose: Purpose::Background,
            edit: false,
            ..add.clone()
        };
        save(&services, &refresh, &locked).await.unwrap();
        owner
            .parental_authorize(Target::settings(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        let authorized = owner.parental_snapshot();
        let added = save(&services, &add, &authorized).await.unwrap().0;
        let expected = services
            .read(move |store| store.source_incarnation(added))
            .await
            .unwrap();
        // Deletion queues eagerly, so hold the writer until its captured grant
        // has been revoked. Otherwise a fast worker may legitimately delete the
        // source before the lock, making this assertion a scheduling race.
        let (started, ready) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel();
        let writer = services.call(move |_| {
            started.send(()).unwrap();
            held.recv_timeout(std::time::Duration::from_secs(30))
                .unwrap();
            Ok(())
        });
        ready
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let pending = crate::library::delete_source(&owner, added, expected.clone());
        owner.parental_lock();
        release.send(()).unwrap();
        writer.await.unwrap();
        assert!(pending.await.is_err());
        assert!(
            services
                .read(move |store| Ok(store.source(added)?.is_some()))
                .await
                .unwrap(),
            "a rejected queued deletion must retain its source"
        );
        owner
            .parental_authorize(Target::settings(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        assert!(
            crate::library::delete_source(&owner, added, expected)
                .await
                .unwrap()
        );
        assert!(owner.drain_services());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn staged_verify_grants_only_when_consumed_and_keeps_failure_accounting() {
        let dir = tempfile::tempdir().unwrap();
        let owner = std::rc::Rc::new(Runtime::new(crate::Ports::new(
            dir.path().to_owned(),
            |_| Ok(iptv_store_sqlite::DatabaseKey::from_bytes([0x72; 32])),
        )));
        owner.start_services();
        let id = owner
            .services()
            .call(|store| store.add_source(&source("generated-staged")))
            .await
            .unwrap();
        owner
            .parental_change_pin(None, Pin::parse("2468").unwrap())
            .await
            .unwrap();
        owner
            .set_setting("parental.live_enabled", iptv_settings::Value::Bool(true))
            .unwrap();
        let chan_a = Target::live(id.0, "generated-a");
        let chan_b = Target::live(id.0, "generated-b");
        owner
            .parental_set_blocked(chan_a.clone(), true)
            .await
            .unwrap();
        owner
            .parental_set_blocked(chan_b.clone(), true)
            .await
            .unwrap();
        owner.parental_lock();

        // Unlock channel A, then verify channel B without consuming the grant.
        owner
            .parental_authorize(chan_a.clone(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        assert!(owner.parental_allowed(&chan_a));
        assert!(!owner.parental_allowed(&chan_b));

        let unconsumed = owner
            .parental_verify_pin(chan_b.clone(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        assert!(
            !owner.parental_allowed(&chan_b),
            "verification alone must not activate the grant"
        );
        drop(unconsumed);
        assert!(
            owner.parental_allowed(&chan_a),
            "discarding an unconsumed grant must not lock other active grants"
        );
        assert!(!owner.parental_allowed(&chan_b));

        // Locking settings revokes settings grants without invalidating content
        // grants or in-flight content verifications.
        let content_grant = owner
            .parental_verify_pin(chan_b.clone(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        let settings_grant = owner
            .parental_verify_pin(Target::settings(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        owner.parental_lock_settings();
        assert!(
            owner.parental_allowed(&chan_a),
            "locking settings leaves content grants intact"
        );
        assert_eq!(
            owner.parental_grant(settings_grant),
            Err(Error::Locked),
            "locking settings invalidates pending settings grants"
        );
        owner
            .parental_grant(content_grant)
            .expect("locking settings must not invalidate a content grant");
        assert!(owner.parental_allowed(&chan_b));

        // A global lock invalidates a pending content grant.
        let stale_epoch = owner
            .parental_verify_pin(chan_b.clone(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        owner.parental_lock();
        assert_eq!(owner.parental_grant(stale_epoch), Err(Error::Locked));
        assert!(!owner.parental_allowed(&chan_b));

        // Failed attempts are still durably recorded on verify_pin even without grant consumption.
        let mut saw_backoff = false;
        for _ in 0..8 {
            match owner
                .parental_verify_pin(chan_b.clone(), Pin::parse("1111").unwrap())
                .await
            {
                Err(Error::Incorrect) => {}
                Err(Error::RetryAfter(_)) => {
                    saw_backoff = true;
                    break;
                }
                other => panic!("unexpected wrong-PIN result: {other:?}"),
            }
        }
        assert!(
            saw_backoff,
            "failed attempts on parental_verify_pin must trigger durable backoff"
        );
        assert!(owner.drain_services());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn staged_credential_commit_does_not_unlock_settings_until_consumed() {
        let dir = tempfile::tempdir().unwrap();
        let owner = std::rc::Rc::new(Runtime::new(crate::Ports::new(
            dir.path().to_owned(),
            |_| Ok(iptv_store_sqlite::DatabaseKey::from_bytes([0x73; 32])),
        )));
        owner.start_services();
        let id = owner
            .services()
            .call(|store| store.add_source(&source("generated-commit")))
            .await
            .unwrap();
        let first_code = owner
            .parental_change_pin(None, Pin::parse("2468").unwrap())
            .await
            .unwrap();
        owner
            .set_setting("parental.live_enabled", iptv_settings::Value::Bool(true))
            .unwrap();
        let chan = Target::live(id.0, "generated-chan");
        owner
            .parental_set_blocked(chan.clone(), true)
            .await
            .unwrap();
        owner.parental_lock();
        owner
            .parental_authorize(chan.clone(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        assert!(owner.parental_allowed(&chan));

        // Staged PIN change commits durably and revokes prior grants without unlocking settings.
        let committed = owner
            .parental_commit_change_pin(
                Some(Pin::parse("2468").unwrap()),
                Pin::parse("1357").unwrap(),
            )
            .await
            .unwrap();
        assert!(!owner.parental_allowed(&chan));
        assert!(
            !owner.parental_settings_allowed(),
            "staged change must not unlock settings before parental_grant"
        );
        let (second_code, grant) = committed.into_parts();
        assert_ne!(&*first_code, &*second_code);
        owner.parental_grant(grant).unwrap();
        assert!(owner.parental_settings_allowed());

        // Staged recovery commits durably; dropping its grant leaves settings locked.
        let recovered = owner
            .parental_commit_recover_pin(second_code, Pin::parse("8642").unwrap())
            .await
            .unwrap();
        assert!(!owner.parental_settings_allowed());
        drop(recovered);
        assert!(!owner.parental_settings_allowed());
        assert!(owner.drain_services());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn admit_and_reserve_viewing_is_atomic_across_denied_stale_and_admitted_paths() {
        let dir = tempfile::tempdir().unwrap();
        let owner = std::rc::Rc::new(Runtime::new(crate::Ports::new(
            dir.path().to_owned(),
            |_| Ok(iptv_store_sqlite::DatabaseKey::from_bytes([0x66; 32])),
        )));
        owner.start_services();
        let source_id = owner
            .services()
            .call(|store| store.add_source(&source("generated-admit")))
            .await
            .unwrap();
        owner
            .parental_change_pin(None, Pin::parse("2468").unwrap())
            .await
            .unwrap();
        owner
            .set_setting("parental.live_enabled", iptv_settings::Value::Bool(true))
            .unwrap();
        owner
            .set_setting(
                "parental.unlock_window",
                iptv_settings::Value::Enum("every_time".into()),
            )
            .unwrap();
        let chan_a = Target::live(source_id.0, "chan-a");
        let chan_b = Target::live(source_id.0, "chan-b");
        owner
            .parental_set_blocked(chan_a.clone(), true)
            .await
            .unwrap();
        owner
            .parental_set_blocked(chan_b.clone(), true)
            .await
            .unwrap();
        owner.parental_lock();

        // Unlock chan_a first.
        let grant_a = owner
            .parental_verify_pin(chan_a.clone(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        assert_eq!(
            owner.admit_and_reserve_viewing(
                0,
                Some((source_id, "chan-a")),
                true,
                Some(&chan_a),
                None,
                Some(grant_a),
            ),
            ViewingAdmission::Admitted
        );
        assert!(owner.parental_allowed(&chan_a));

        // Denied tune to chan_b must NOT leave chan_a's unlock.
        assert_eq!(
            owner.admit_and_reserve_viewing(
                0,
                Some((source_id, "chan-b")),
                true,
                Some(&chan_b),
                Some(&chan_a),
                None,
            ),
            ViewingAdmission::ParentalRequired(chan_b.clone())
        );
        assert!(
            owner.parental_allowed(&chan_a),
            "denied tune must preserve the prior channel's parental unlock"
        );

        // Mismatched VerifiedGrant target must be rejected without touching chan_a.
        let wrong_grant = owner
            .parental_verify_pin(chan_a.clone(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        assert_eq!(
            owner.admit_and_reserve_viewing(
                0,
                Some((source_id, "chan-b")),
                true,
                Some(&chan_b),
                Some(&chan_a),
                Some(wrong_grant),
            ),
            ViewingAdmission::ParentalRequired(chan_b.clone())
        );
        assert!(owner.parental_allowed(&chan_a));

        // Capacity-full must reject without leaving chan_a or consuming chan_b's unlock.
        let cast_lease = owner.reserve_cast_viewing(source_id).unwrap();
        owner
            .set_setting("playlists.max_connections", iptv_settings::Value::Int(1))
            .unwrap();
        let grant_b_full = owner
            .parental_verify_pin(chan_b.clone(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        assert_eq!(
            owner.admit_and_reserve_viewing(
                0,
                Some((source_id, "chan-b")),
                true,
                Some(&chan_b),
                Some(&chan_a),
                Some(grant_b_full),
            ),
            ViewingAdmission::CapacityFull
        );
        assert!(
            owner.parental_allowed(&chan_a),
            "capacity-full rejection must preserve the prior channel's parental unlock"
        );
        assert!(
            !owner.parental_allowed(&chan_b),
            "capacity-full rejection must not activate the denied target's parental unlock"
        );
        drop(cast_lease);

        // Preparing transport for a new Sports airing leaves the previous
        // authorization in place and only borrows the new game's PIN grant.
        let grant_b = owner
            .parental_verify_pin(chan_b.clone(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        assert_eq!(
            owner.reserve_sports_viewing(
                0,
                source_id,
                "chan-b",
                SportsViewingKind::Live,
                Some(&grant_b)
            ),
            ViewingAdmission::Admitted
        );
        assert!(owner.parental_allowed(&chan_a));
        assert!(!owner.parental_allowed(&chan_b));
        let staged = owner.viewing_reservation_revision(0).unwrap();
        assert!(owner.release_viewing_revision(0, staged));
        assert!(owner.parental_allowed(&chan_a));

        // The ordinary terminal handover can now consume that same grant.
        assert_eq!(
            owner.admit_and_reserve_viewing(
                0,
                Some((source_id, "chan-b")),
                true,
                Some(&chan_b),
                Some(&chan_a),
                Some(grant_b),
            ),
            ViewingAdmission::Admitted
        );
        assert!(owner.parental_allowed(&chan_b));
        assert!(!owner.release_viewing_revision(0, staged));
        assert!(owner.viewing_reservation_revision(0).is_some());
        assert!(
            !owner.parental_allowed(&chan_a),
            "admitted tune must release the prior channel's until_closed unlock"
        );

        // A VerifiedGrant whose lock epoch moved (via parental_lock) must be rejected.
        let stale_grant = owner
            .parental_verify_pin(chan_a.clone(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        owner.parental_lock();
        assert_eq!(
            owner.admit_and_reserve_viewing(
                0,
                Some((source_id, "chan-a")),
                true,
                Some(&chan_a),
                Some(&chan_b),
                Some(stale_grant),
            ),
            ViewingAdmission::ParentalRequired(chan_a.clone())
        );
        assert!(!owner.parental_allowed(&chan_a));

        assert!(owner.drain_services());
    }

    /// A runtime with a PIN, live parental control on and the "every time" unlock
    /// window, a blocked channel `chan-a`, and an unblocked channel `chan-free`.
    async fn admission_fixture(
        key: u8,
    ) -> (
        std::rc::Rc<Runtime>,
        tempfile::TempDir,
        iptv_library::SourceId,
        Target,
        Target,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let owner = std::rc::Rc::new(Runtime::new(crate::Ports::new(
            dir.path().to_owned(),
            move |_| Ok(iptv_store_sqlite::DatabaseKey::from_bytes([key; 32])),
        )));
        owner.start_services();
        let source_id = owner
            .services()
            .call(|store| store.add_source(&source("generated-admit-surfaces")))
            .await
            .unwrap();
        owner
            .parental_change_pin(None, Pin::parse("2468").unwrap())
            .await
            .unwrap();
        owner
            .set_setting("parental.live_enabled", iptv_settings::Value::Bool(true))
            .unwrap();
        owner
            .set_setting(
                "parental.unlock_window",
                iptv_settings::Value::Enum("every_time".into()),
            )
            .unwrap();
        let blocked = Target::live(source_id.0, "chan-a");
        let free = Target::live(source_id.0, "chan-free");
        owner
            .parental_set_blocked(blocked.clone(), true)
            .await
            .unwrap();
        owner.parental_lock();
        (owner, dir, source_id, blocked, free)
    }

    // Step B0, difference 3a. What an admission does to the parental state
    // besides the PIN check, by surface and by entry point. Live TV's
    // `admit_and_reserve_viewing` applies "an unblocked channel played" on
    // every surface, a tile's included; `reserve_sports_viewing` never does
    // (the app applies it for Sports on the main surface only, in
    // `sports_tune.rs`). A shared commit would change one of them.
    #[tokio::test(flavor = "current_thread")]
    async fn live_admission_applies_unblocked_played_on_every_surface_and_a_sports_reservation_never_does()
     {
        let (owner, _dir, source_id, blocked, free) = admission_fixture(0x67).await;
        let unlock = async |owner: &Runtime| {
            let grant = owner
                .parental_verify_pin(blocked.clone(), Pin::parse("2468").unwrap())
                .await
                .unwrap();
            owner.parental_grant(grant).unwrap();
            assert!(owner.parental_allowed(&blocked), "precondition: unlocked");
        };

        // Live TV, main surface: the unblocked channel re-locks the blocked one.
        unlock(&owner).await;
        assert_eq!(
            owner.admit_and_reserve_viewing(0, None, true, Some(&free), None, None),
            ViewingAdmission::Admitted
        );
        assert!(
            !owner.parental_allowed(&blocked),
            "an unblocked live channel played on surface 0 locks again"
        );

        // Live TV, a tile (surface 1): the same.
        unlock(&owner).await;
        assert_eq!(
            owner.admit_and_reserve_viewing(1, None, true, Some(&free), None, None),
            ViewingAdmission::Admitted
        );
        assert!(
            !owner.parental_allowed(&blocked),
            "an unblocked live channel played on a tile locks again"
        );

        // Live TV, an archive start: no re-lock (the rule is for live).
        unlock(&owner).await;
        assert_eq!(
            owner.admit_and_reserve_viewing(0, None, false, Some(&free), None, None),
            ViewingAdmission::Admitted
        );
        assert!(
            owner.parental_allowed(&blocked),
            "an archive start does not apply `unblocked channel played`"
        );

        // Sports: a reservation touches no parental state, on any surface.
        for surface in [0, 1] {
            assert_eq!(
                owner.reserve_sports_viewing(
                    surface,
                    source_id,
                    "chan-free",
                    SportsViewingKind::Live,
                    None
                ),
                ViewingAdmission::Admitted
            );
            assert!(
                owner.parental_allowed(&blocked),
                "a Sports reservation on surface {surface} applies nothing to the parental state"
            );
            let revision = owner.viewing_reservation_revision(surface).unwrap();
            assert!(owner.release_viewing_revision(surface, revision));
        }
        assert!(owner.drain_services());
    }

    // Step B0. The viewing lease around a refused or granted admission: a
    // refusal for a stale grant leaves no reservation on the surface, and a
    // granted admission leaves exactly one, which release by revision removes
    // and a second release does not (the revision moved on). The branch where
    // a grant goes stale between the reservation and its activation cannot be
    // reached from here (nothing moves inside the call); it releases the
    // surface (`admit_and_reserve_viewing`), and a test needs a seam.
    // Step B0, Sports side of the lease (found by the non-author review of
    // #1121): a refused Sports reservation leaves no lease, whether the PIN
    // check or the stream limit refused it.
    #[tokio::test(flavor = "current_thread")]
    async fn a_refused_sports_reservation_leaves_no_lease_for_a_locked_channel_or_full_streams() {
        let (owner, _dir, source_id, blocked, _free) = admission_fixture(0x69).await;
        assert_eq!(
            owner.reserve_sports_viewing(0, source_id, "chan-a", SportsViewingKind::Live, None),
            ViewingAdmission::ParentalRequired(blocked)
        );
        assert_eq!(
            owner.viewing_reservation_revision(0),
            None,
            "the PIN check comes before the reservation"
        );

        let _cast = owner.reserve_cast_viewing(source_id).unwrap();
        owner
            .set_setting("playlists.max_connections", iptv_settings::Value::Int(1))
            .unwrap();
        assert_eq!(
            owner.reserve_sports_viewing(0, source_id, "chan-free", SportsViewingKind::Live, None),
            ViewingAdmission::CapacityFull
        );
        assert_eq!(
            owner.viewing_reservation_revision(0),
            None,
            "a refused reservation leaves no lease"
        );
        assert!(owner.drain_services());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_refused_admission_leaves_no_reservation_and_a_granted_one_leaves_one() {
        let (owner, _dir, source_id, blocked, _free) = admission_fixture(0x68).await;
        let stale = owner
            .parental_verify_pin(blocked.clone(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        owner.parental_lock();
        assert_eq!(
            owner.admit_and_reserve_viewing(
                0,
                Some((source_id, "chan-a")),
                true,
                Some(&blocked),
                None,
                Some(stale),
            ),
            ViewingAdmission::ParentalRequired(blocked.clone())
        );
        assert_eq!(
            owner.viewing_reservation_revision(0),
            None,
            "a stale grant is refused before anything is reserved"
        );
        assert_eq!(
            owner.admit_and_reserve_viewing(
                0,
                Some((source_id, "chan-a")),
                true,
                Some(&blocked),
                None,
                None,
            ),
            ViewingAdmission::ParentalRequired(blocked.clone())
        );
        assert_eq!(
            owner.viewing_reservation_revision(0),
            None,
            "a locked channel without a grant is refused before anything is reserved"
        );

        let grant = owner
            .parental_verify_pin(blocked.clone(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        assert_eq!(
            owner.admit_and_reserve_viewing(
                0,
                Some((source_id, "chan-a")),
                true,
                Some(&blocked),
                None,
                Some(grant),
            ),
            ViewingAdmission::Admitted
        );
        let revision = owner
            .viewing_reservation_revision(0)
            .expect("an admitted start holds the surface's lease");
        assert!(owner.release_viewing_revision(0, revision));
        assert_eq!(owner.viewing_reservation_revision(0), None);
        assert!(
            !owner.release_viewing_revision(0, revision),
            "a second release by the same revision releases nothing"
        );
        assert!(owner.drain_services());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn characterize_settings_pin_scope_credentials_grant_and_expiry_matrix() {
        let directory = tempfile::tempdir().unwrap();
        let owner = std::rc::Rc::new(Runtime::new(crate::Ports::new(
            directory.path().to_owned(),
            |_| Ok(iptv_store_sqlite::DatabaseKey::from_bytes([0x79; 32])),
        )));
        owner.start_services();

        // Before parental_refresh, runtime fails closed even with no PIN.
        assert!(!owner.parental_is_ready());
        assert!(!owner.parental_has_pin());
        assert!(!owner.parental_settings_allowed());

        // Missing PIN after refresh: allowed under both scopes.
        owner.parental_refresh().await.unwrap();
        assert!(owner.parental_is_ready());
        assert!(!owner.parental_has_pin());
        assert!(owner.parental_settings_allowed());
        owner
            .set_setting("guide.autoplay", iptv_settings::Value::Bool(false))
            .unwrap();
        owner
            .set_setting(
                "parental.require_pin_for",
                iptv_settings::Value::choice("blocked_content_and_settings"),
            )
            .unwrap();
        assert!(owner.parental_settings_allowed());
        owner
            .set_setting("guide.autoplay", iptv_settings::Value::Bool(true))
            .unwrap();

        // Configure PIN and switch to blocked_content scope, then lock.
        owner
            .parental_change_pin(None, Pin::parse("2468").unwrap())
            .await
            .unwrap();
        owner
            .set_setting(
                "parental.require_pin_for",
                iptv_settings::Value::choice("blocked_content"),
            )
            .unwrap();
        owner
            .set_setting(
                "parental.unlock_window",
                iptv_settings::Value::choice("min_10"),
            )
            .unwrap();
        owner.parental_lock();
        assert!(owner.parental_has_pin());
        assert!(!owner.parental_settings_allowed());

        // Under blocked_content + locked PIN: ordinary setting writes succeed,
        // stricter parental.* setting writes fail with SettingsLocked.
        owner
            .set_setting("guide.autoplay", iptv_settings::Value::Bool(false))
            .unwrap();
        assert!(matches!(
            owner.set_setting("parental.live_enabled", iptv_settings::Value::Bool(false)),
            Err(crate::model::SaveError::ParentalLocked)
        ));

        // Open settings grant allows parental.* edits and changing scope.
        let grant = owner
            .parental_verify_pin(Target::settings(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        owner.parental_grant(grant).unwrap();
        assert!(owner.parental_settings_allowed());
        owner
            .set_setting("parental.live_enabled", iptv_settings::Value::Bool(false))
            .unwrap();
        owner
            .set_setting(
                "parental.require_pin_for",
                iptv_settings::Value::choice("blocked_content_and_settings"),
            )
            .unwrap();
        // Open settings grant survives policy change.
        assert!(owner.parental_settings_allowed());
        owner
            .set_setting("guide.autoplay", iptv_settings::Value::Bool(true))
            .unwrap();

        // Settings-only relock revokes the grant: both ordinary and parental.*
        // edits now fail under blocked_content_and_settings.
        owner.parental_lock_settings();
        assert!(owner.parental_has_pin());
        assert!(!owner.parental_settings_allowed());
        assert!(matches!(
            owner.set_setting("guide.autoplay", iptv_settings::Value::Bool(false)),
            Err(crate::model::SaveError::ParentalLocked)
        ));
        assert!(matches!(
            owner.set_setting("parental.live_enabled", iptv_settings::Value::Bool(true)),
            Err(crate::model::SaveError::ParentalLocked)
        ));

        // Re-grant under every_time window and verify relock/expiry revokes access.
        let grant = owner
            .parental_verify_pin(Target::settings(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        owner.parental_grant(grant).unwrap();
        assert!(owner.parental_settings_allowed());
        owner
            .set_setting(
                "parental.unlock_window",
                iptv_settings::Value::choice("every_time"),
            )
            .unwrap();
        // EveryTime grant expires once locked.
        owner.parental_lock();
        assert!(!owner.parental_settings_allowed());

        assert!(owner.drain_services());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn settings_pin_scope_and_guard_owner_decisions_cover_all_matrix_cases() {
        let directory = tempfile::tempdir().unwrap();
        let owner = std::rc::Rc::new(Runtime::new(crate::Ports::new(
            directory.path().to_owned(),
            |_| Ok(iptv_store_sqlite::DatabaseKey::from_bytes([0x7a; 32])),
        )));
        owner.start_services();

        // Exhaustive truth-table check across all 32 (guard, scope, has_pin, settings_allowed) cells.
        for scope in [
            SettingsPinScope::BlockedContent,
            SettingsPinScope::BlockedContentAndSettings,
        ] {
            let covers_settings = scope == SettingsPinScope::BlockedContentAndSettings;
            for has_pin in [false, true] {
                for settings_allowed in [false, true] {
                    assert_eq!(
                        SettingsGuard::SettingsArea.requires_pin(scope, has_pin, settings_allowed),
                        covers_settings && !settings_allowed,
                        "SettingsArea ({scope:?}, has_pin={has_pin}, allowed={settings_allowed})"
                    );
                    assert_eq!(
                        SettingsGuard::ConfiguredPin.requires_pin(scope, has_pin, settings_allowed),
                        has_pin && !settings_allowed,
                        "ConfiguredPin ({scope:?}, has_pin={has_pin}, allowed={settings_allowed})"
                    );
                    assert_eq!(
                        SettingsGuard::SettingEdit("guide.autoplay").requires_pin(
                            scope,
                            has_pin,
                            settings_allowed
                        ),
                        covers_settings && (!has_pin || !settings_allowed),
                        "SettingEdit(ordinary) ({scope:?}, has_pin={has_pin}, allowed={settings_allowed})"
                    );
                    assert_eq!(
                        SettingsGuard::SettingEdit("parental.live_enabled").requires_pin(
                            scope,
                            has_pin,
                            settings_allowed
                        ),
                        !has_pin || !settings_allowed,
                        "SettingEdit(parental.*) ({scope:?}, has_pin={has_pin}, allowed={settings_allowed})"
                    );
                }
            }
        }

        // Pre-refresh (!ready) under default BlockedContent: fail-closed on parental_settings_allowed.
        assert!(!owner.parental_is_ready());
        assert!(!owner.parental_settings_guard(SettingsGuard::SettingsArea));
        assert!(!owner.parental_settings_guard(SettingsGuard::ConfiguredPin));
        assert!(!owner.parental_settings_guard(SettingsGuard::SettingEdit("guide.autoplay")));
        assert!(owner.parental_settings_guard(SettingsGuard::SettingEdit("parental.live_enabled")));

        // Live Runtime check: missing PIN under both scopes -> configured locked -> granted -> expired -> relocked.
        owner.parental_refresh().await.unwrap();
        assert_eq!(owner.parental_pin_scope(), SettingsPinScope::BlockedContent);
        assert!(!owner.parental_settings_guard(SettingsGuard::SettingsArea));
        assert!(!owner.parental_settings_guard(SettingsGuard::ConfiguredPin));
        assert!(!owner.parental_settings_guard(SettingsGuard::SettingEdit("guide.autoplay")));
        assert!(owner.parental_settings_guard(SettingsGuard::SettingEdit("parental.live_enabled")));

        // Missing PIN under BlockedContentAndSettings: SettingsArea & ConfiguredPin allow,
        // SettingEdit (both ordinary and parental.*) still requires PIN setup.
        owner
            .set_setting(
                "parental.require_pin_for",
                iptv_settings::Value::choice("blocked_content_and_settings"),
            )
            .unwrap();
        assert_eq!(
            owner.parental_pin_scope(),
            SettingsPinScope::BlockedContentAndSettings
        );
        assert!(!owner.parental_settings_guard(SettingsGuard::SettingsArea));
        assert!(!owner.parental_settings_guard(SettingsGuard::ConfiguredPin));
        assert!(owner.parental_settings_guard(SettingsGuard::SettingEdit("guide.autoplay")));
        assert!(owner.parental_settings_guard(SettingsGuard::SettingEdit("parental.live_enabled")));

        owner
            .parental_change_pin(None, Pin::parse("2468").unwrap())
            .await
            .unwrap();
        owner
            .set_setting(
                "parental.require_pin_for",
                iptv_settings::Value::choice("blocked_content"),
            )
            .unwrap();
        owner
            .set_setting(
                "parental.unlock_window",
                iptv_settings::Value::choice("min_10"),
            )
            .unwrap();
        owner.parental_lock();
        assert_eq!(owner.parental_pin_scope(), SettingsPinScope::BlockedContent);
        assert!(!owner.parental_settings_guard(SettingsGuard::SettingsArea));
        assert!(owner.parental_settings_guard(SettingsGuard::ConfiguredPin));
        assert!(!owner.parental_settings_guard(SettingsGuard::SettingEdit("guide.autoplay")));
        assert!(owner.parental_settings_guard(SettingsGuard::SettingEdit("parental.live_enabled")));

        let grant = owner
            .parental_verify_pin(Target::settings(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        owner.parental_grant(grant).unwrap();
        owner
            .set_setting(
                "parental.require_pin_for",
                iptv_settings::Value::choice("blocked_content_and_settings"),
            )
            .unwrap();
        assert_eq!(
            owner.parental_pin_scope(),
            SettingsPinScope::BlockedContentAndSettings
        );
        assert!(!owner.parental_settings_guard(SettingsGuard::SettingsArea));
        assert!(!owner.parental_settings_guard(SettingsGuard::ConfiguredPin));
        assert!(!owner.parental_settings_guard(SettingsGuard::SettingEdit("guide.autoplay")));
        assert!(
            !owner.parental_settings_guard(SettingsGuard::SettingEdit("parental.live_enabled"))
        );

        // Time-expired grant under min_10: backdate grant timestamp to 0 without explicit lock.
        owner
            .parental
            .borrow_mut()
            .access
            .unlock(Target::settings(), 0);
        assert!(owner.parental_settings_guard(SettingsGuard::SettingsArea));
        assert!(owner.parental_settings_guard(SettingsGuard::ConfiguredPin));
        assert!(owner.parental_settings_guard(SettingsGuard::SettingEdit("guide.autoplay")));
        assert!(owner.parental_settings_guard(SettingsGuard::SettingEdit("parental.live_enabled")));

        // Re-grant then verify settings-only relock revokes access.
        let grant = owner
            .parental_verify_pin(Target::settings(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        owner.parental_grant(grant).unwrap();
        assert!(!owner.parental_settings_guard(SettingsGuard::SettingsArea));
        owner.parental_lock_settings();
        assert!(owner.parental_settings_guard(SettingsGuard::SettingsArea));
        assert!(owner.parental_settings_guard(SettingsGuard::ConfiguredPin));
        assert!(owner.parental_settings_guard(SettingsGuard::SettingEdit("guide.autoplay")));
        assert!(owner.parental_settings_guard(SettingsGuard::SettingEdit("parental.live_enabled")));

        assert!(owner.flush_files(std::time::Duration::from_secs(2)));
        assert!(owner.drain_services());

        // Reopened persisted runtime pre-refresh (!ready) with BlockedContentAndSettings:
        // SettingsArea and SettingEdit fail closed before parental_refresh().
        let reopened = std::rc::Rc::new(Runtime::new(crate::Ports::new(
            directory.path().to_owned(),
            |_| Ok(iptv_store_sqlite::DatabaseKey::from_bytes([0x7a; 32])),
        )));
        reopened.load_settings();
        assert!(!reopened.parental_is_ready());
        assert_eq!(
            reopened.parental_pin_scope(),
            SettingsPinScope::BlockedContentAndSettings
        );
        assert!(reopened.parental_settings_guard(SettingsGuard::SettingsArea));
        assert!(!reopened.parental_settings_guard(SettingsGuard::ConfiguredPin));
        assert!(reopened.parental_settings_guard(SettingsGuard::SettingEdit("guide.autoplay")));
        assert!(
            reopened.parental_settings_guard(SettingsGuard::SettingEdit("parental.live_enabled"))
        );
        // Guard evaluation short-circuits before checking the live grant when scope/PIN already decides.
        assert!(!SettingsGuard::SettingsArea.evaluate(
            || SettingsPinScope::BlockedContent,
            || panic!("SettingsArea must not query has_pin"),
            || panic!("SettingsArea must not query settings_allowed under BlockedContent"),
        ));
        assert!(!SettingsGuard::ConfiguredPin.evaluate(
            || panic!("ConfiguredPin must not query scope"),
            || false,
            || panic!("ConfiguredPin must not query settings_allowed without a PIN"),
        ));
        assert!(!SettingsGuard::SettingEdit("guide.autoplay").evaluate(
            || SettingsPinScope::BlockedContent,
            || panic!("ordinary SettingEdit must not query has_pin under BlockedContent"),
            || panic!("ordinary SettingEdit must not query settings_allowed under BlockedContent"),
        ));
    }
}
