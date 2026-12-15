# Documentation map

Start with the [project README](../README.md) for installation, supported
platforms and synthetic development setup. Each document below owns its topic;
link to it instead of repeating it.

| Need | Source of truth |
|---|---|
| Layers, dependency rules, crates and the app shell | [Architecture](architecture.md) |
| Reviewing shared decisions, caller obligations and identity across waits | [Sharing decisions across workflows](architecture/workflow-decisions.md) |
| Assessing existing features for migration | [Evidence and review order](plans/2026-12-12-feature-migration.md) |
| Shared operations across Live TV, Sports, recording and multiview | [Operation audit and experiments](plans/2026-12-14-operation-audit.md) |
| The runtime, its service contract, shared live inputs, recording, casting | [runtime](architecture/runtime.md), [service contract](architecture/service-contract.md), [live inputs](architecture/live-inputs.md), [recording, parental and on-demand](architecture/recording-parental-vod.md), [casting](architecture/casting.md) |
| Subsystem owners, checks and the NSH pin | [Development](development.md), [contribution policy](../CONTRIBUTING.md) |
| Worked examples for settings, menus, play-bar buttons, pages and source types | [Feature recipes](recipes.md) |
| Choosing, watching and returning on every input | [Interaction contract](interaction.md) |
| Platform capabilities, limits and casting | [Platform support](platform-support.md) |
| Android, iOS, accessibility and performance verification | [Testing](testing.md) |
| Writing flake-free tests, wait patterns and boundary delays | [Test stability](test-stability.md) |
| Sports matching fixtures, grammar labels and collision regeneration | [Sports matching corpus](sports-matching-corpus.md) |
| CI selection and required checks | [Validation tiers](ci.md) |
| Publishing, signing, updates, store submission and privacy disclosures | [Release runbook](release.md) |
| Encryption, backups and trust boundaries | [Security model](security.md), [vulnerability reporting](../SECURITY.md) |
| App-only VPN controls and proposed profile setup | [VPN plan](plans/2026-12-13-app-vpn.md) |
| Interface languages and translation | [Localization](localization.md) |

Subsystem ownership means responsibility for its contract and regression
evidence. The [development map](development.md) identifies the code boundary.
Before handing off, record the candidate commit, targeted checks, unresolved
device limitations and any data migration or rollback constraints in the change
description.
