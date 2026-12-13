//! Playback provenance and the explicit synthetic-development override.
pub(crate) fn policy(public_only: bool) -> iptv_net::playback::PlaybackPolicy {
    policy_for(public_only, false)
}

pub(crate) fn policy_for(
    public_only: bool,
    allow_https_downgrade: bool,
) -> iptv_net::playback::PlaybackPolicy {
    iptv_net::playback::PlaybackPolicy {
        tunnel: None,
        public_only,
        allow_https_downgrade,
        // Play through the same extra trust anchors the importer uses. This
        // runs on player and JNI threads, which hold no application handle:
        // the anchors come from the configuration no setting changes.
        extra_roots_der: iptv_runtime::network::default_playback_trust_anchors(),
        // Release packages cannot enable private content destinations, even if
        // a fixture URL was accidentally supplied in the build environment.
        #[cfg(debug_assertions)]
        allow_private_fixture: cfg!(test)
            || cfg!(feature = "test-support")
            || iptv_runtime::build_config::DEV_PLAYLIST.is_some(),
    }
}
