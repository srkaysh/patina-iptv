//! The leave-live tests (`stopping_playback_drops_a_lone_parked_resume...`,
//! `...retires_a_staged_sports_choice`) assert that the interpreter restored
//! nothing, by counting `restore_after_sports_stage` calls in a
//! `RestoreProbe`. A probe that never counted would make every "dropped"
//! assertion pass for the wrong reason, so this is its control: the same
//! parked session, resumed by the viewer returning to the channel on screen.

use super::*;
use crate::root::live_tune::{LiveTuneEpoch, RestoreProbe};
use crate::stores::fakes::playback_controllers_tests::{
    FixtureStores,
    seeded::{SeedOptions, run_seeded_async},
};
use crate::stores::shared::SharedCommand;

#[test]
fn the_restore_probe_counts_a_resume_the_viewer_asked_for() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
            let epoch = ui.run(|| {
                let epoch = LiveTuneEpoch::new(0);
                epoch.provide();
                provide(ui);
                epoch
            });
            let probe = RestoreProbe::default();
            ui.run(|| provide_context(probe.clone()));
            let mut session = 0;
            fx.player
                .main()
                .health
                .update(|h| session = h.start(true, 1_000));
            epoch.send(Event::Reopen {
                kind: WorkKind::Reauthorize,
                main_session: Some(session),
                waiting_for_admission: true,
                starting: None,
            });
            assert!(
                epoch.has_parked_resume(),
                "the transport on screen is parked"
            );
            probe.0.set(0);

            epoch.returned_to_current();

            assert_eq!(probe.0.get(), 1, "resumed, once");
            assert!(!epoch.has_parked_resume(), "and no longer parked");
            fx.dispose();
        })
    });
}
