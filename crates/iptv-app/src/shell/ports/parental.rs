//! Live runtime adapter for [`ParentalPort`].
//!
//! Holds only the narrow `Rc<Runtime>` handle — no `Ui`, no ambient calls,
//! and no sibling feature imports.

use std::rc::Rc;

use iptv_core::parental::{Pin, Target};
use iptv_runtime::Runtime;
use iptv_runtime::parental::{CommittedCredential, Error, VerifiedGrant};

use crate::stores::parental::ParentalPort;
use crate::stores::ports::BoxFuture;

pub(crate) struct LiveParentalPort {
    runtime: Rc<Runtime>,
}

impl LiveParentalPort {
    pub(crate) fn new(runtime: Rc<Runtime>) -> Self {
        Self { runtime }
    }
}

impl ParentalPort for LiveParentalPort {
    fn has_pin(&self) -> bool {
        self.runtime.parental_has_pin()
    }

    fn blocked_targets(&self) -> Vec<Target> {
        self.runtime.parental_blocked_targets()
    }

    fn target_name(&self, target: &Target) -> Option<String> {
        self.runtime.parental_name(target)
    }

    fn lock(&self) {
        self.runtime.parental_lock();
    }

    fn lock_settings(&self) {
        self.runtime.parental_lock_settings();
    }

    fn grant(&self, grant: VerifiedGrant) -> Result<(), Error> {
        self.runtime.parental_grant(grant)
    }

    fn enable_protection(&self, target: &Target) -> Result<(), ()> {
        self.runtime
            .parental_enable_protection(target.kind)
            .map_err(|_| ())
    }

    fn refresh(&self) -> BoxFuture<Result<(), Error>> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move { runtime.parental_refresh().await })
    }

    fn check(&self, target: Target) -> BoxFuture<Result<(), Error>> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move {
            let result = runtime.parental_check(&target).await;
            #[cfg(feature = "test-support")]
            runtime
                .wait_boundary_hold("store_results", "parental_check")
                .await;
            result
        })
    }

    fn verify_pin(&self, target: Target, pin: Pin) -> BoxFuture<Result<VerifiedGrant, Error>> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move {
            let result = runtime.parental_verify_pin(target, pin).await;
            #[cfg(feature = "test-support")]
            if result.is_ok() {
                runtime
                    .wait_boundary_hold("store_results", "parental_verified")
                    .await;
            }
            result
        })
    }

    #[cfg(feature = "test-support")]
    fn verification_discarded(&self) -> BoxFuture<()> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move {
            runtime
                .wait_boundary_hold("store_results", "parental_verify_discarded")
                .await;
        })
    }

    fn commit_change_pin(
        &self,
        old: Option<Pin>,
        new: Pin,
    ) -> BoxFuture<Result<CommittedCredential, Error>> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move { runtime.parental_commit_change_pin(old, new).await })
    }

    fn commit_recover_pin(
        &self,
        code: zeroize::Zeroizing<String>,
        new: Pin,
    ) -> BoxFuture<Result<CommittedCredential, Error>> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move { runtime.parental_commit_recover_pin(code, new).await })
    }

    fn set_blocked(&self, target: Target, blocked: bool) -> BoxFuture<Result<(), Error>> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move { runtime.parental_set_blocked(target, blocked).await })
    }
}
