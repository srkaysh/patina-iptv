## Description

<!-- Briefly describe the changes and link any related issues or audit finding IDs. -->

<!-- For workflow changes, name the decision owner, steps callers gain or lose,
what survives an async wait and the tests that prove it. See
https://github.com/teng-lin/patina-iptv/blob/master/docs/architecture.md#five-principles -->

## Workflow sites

<!-- CI lists, first in the coupling report's step summary, each function this
PR newly makes a workflow site: it commands two or more other features on one
path and is not in operation-owners.tsv. Answer each one here:
`owner: <workflow>` (it runs the sequence; add its row to operation-owners.tsv),
`leave: <reason>` (callers run different steps under different conditions; add
its row), or `fix: <what you changed instead>`. Write "none listed" when the
section is empty. See
https://github.com/teng-lin/patina-iptv/blob/master/docs/architecture.md#workflow-sites -->

## Scorecard

<!-- Required for a refactor, and read before it is marked Ready. Give the five
measures of the refactoring scorecard, before and after, with what you counted:
change propagation, caller obligations, decision ownership, boundary correctness
and independent testability. A measure you did not run is "unverified", with the
reason. Write "not a refactor" for anything else. See
https://github.com/teng-lin/patina-iptv/blob/master/docs/architecture.md#refactoring-scorecard -->

## Release note

<!-- Optional. One plain-language sentence a user would notice, for the release's
changelog, or "none" for CI, tests, refactors and docs. Never edit CHANGELOG.md:
it is written when a release is prepared (docs/release.md, Release notes). -->

## Pre-merge Checklist

- [ ] **Synthetic data only:** Confirmed that tests, fixtures, docs, logs, screenshots, and commit messages contain only synthetic/mock data. No real provider URLs, names, channel lists, or credentials.
- [ ] **Checks pass:** Ran the [quick pre-PR checks](https://github.com/teng-lin/patina-iptv/blob/master/CONTRIBUTING.md#check-before-you-send-a-change) locally. CI runs the full validation plan.
- [ ] **Portable core:** Portable crates (`iptv-core`, `iptv-presentation`, `iptv-nav`, `iptv-settings`, `iptv-providers`, `iptv-epg`, `iptv-guide`, `iptv-import`, `iptv-search`, `iptv-library`) do not depend on NSH or platform APIs and build for `wasm32-unknown-unknown`.
- [ ] **Independent design:** No code, artwork, icons, fonts, layouts, or wording copied from reference APKs. The original Patina palette and UX design are preserved.
- [ ] **Flaky-test fixes:** Names the matching category in `docs/test-stability.md` (or adds a new one there), with fail-before/pass-after evidence (`IPTV_TEST_BOUNDARY_DELAY_MS` where it applies). Skip if this PR fixes no flaky test.

### Device verification (if applicable)

*Required for changes to `hosts/android`, video layer (`video.rs`, `player.rs`, `tv.player`), Android input, or Android storage/threading.*

- [ ] Tested on Android TV (device or emulator profile `tv36`) using synthetic fixtures.
- [ ] Tested on Android tablet (device or emulator profile `tab36`) using synthetic fixtures.
- [ ] Tested on desktop (Linux / macOS / Windows) if applicable.
<!-- Describe the devices and scenarios you tested. List any Android device or TalkBack runs a maintainer needs to complete. -->
