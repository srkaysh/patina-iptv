# Which existing features should move to the presentation model?

**12 December 2026 · Proposed review order**

Keep the current Rust UI. Migrate one existing decision when a delayed
choice can act on the wrong content, or when a product rule is duplicated
and a change demonstrates the maintenance cost. Leave working boundaries
alone. Complete the [Recordings reviews](#recordings) before expanding.

## Recordings

- Guide captures a recording target at dispatch. The test changes focus and
  catalog order before delivery. The original channel must record or the
  runtime must reject the request. The reverse lookup disappears and
  Recordings hooks fall from 11 to 9. The Guide badge query remains useful.
- A held Cancel reached the shared Stop path after a scheduler claim in
  the original implementation. The regression test failed. A conditional
  Scheduled transition prevents Cancel from signaling the worker. Review
  the Scheduled-only product rule and the separate Android device checks.
- A single presentation rule can drive independent views. Temporarily
  suppressing Play from beginning for partial media broke both pilot
  expectations. Changing only those expectations passed both, including
  the unchanged completed menu. This demonstrates that policy can be
  shared. It does not measure developer productivity.
- The experiment versus `df6388e07` reduced scanned crossings from 1,472
  to 1,470. Store methods remained at 34 and port methods at 28. The CI
  count fell from 40 to 34 because it expands locally declared enum
  variants. Moving that enum accounts for the drop.

The pilot used small mounted renderers and synthetic data on one desktop.
No evidence yet establishes that a rewrite pays for itself, reduces
production defects overall or makes design work faster.

## Where to look first

The [store inventory](../../crates/iptv-app/tests/app/architecture-data/converted-stores.tsv)
at `f8ac8c5fa` lists 35 stores. For each, count a commit once if it
changed the store file and at least one of its listed views. Of the last
150 first-parent commits (5–12 December), 81 changed app sources and
67 changed 1–20 app source paths. The smaller sample limits the effect
of broad edits. Both columns count commits, and a commit can touch more
than one feature.

| Feature | Both in smaller sample (67) | Both in all app changes (81) |
| --- | ---: | ---: |
| Guide | 4 | 7 |
| Sports | 4 | 7 |
| Device sync | 3 | 3 |
| Panels | 2 | 8 |
| On demand | 2 | 3 |

These are leads for review. For example, the three sync changes introduced
and redesigned the feature (#682, #688, #692). Editing both layers was
expected. Panels ranks first only when large changes are included.
Recordings had zero paired edits in the smaller sample despite the Cancel
bug. Files outside the inventory and older file names are missed.

To reproduce, read the inventory with `git show f8ac8c5fa:crates/iptv-app/tests/app/architecture-data/converted-stores.tsv`.
Run `git log --first-parent -150 --format=@@%h --name-only --no-renames f8ac8c5fa`.
Split on each @@ marker, keep paths under `crates/iptv-app/src/`, strip
that prefix and match the second and comma-separated third TSV fields.
Use the path count before matching to select the smaller sample.

## Review sequence for existing code

Each row is a queue for investigation. A feature can finish review with
existing coverage and no code change. Take one operation at a time.

| Order | Existing features | First check and acceptance evidence |
| --- | --- | --- |
| 1 | Guide, channels list, favorites editor, menu | Hold a watch or favorite action across catalog reorder and source replacement. Compare the key-based favorite removal in `root/guide.rs` with the `watch_focused` path. Verify the same channel or an explicit refusal. Keep the scrolling budget. |
| 2 | Sports, search, on demand, panels, play bar | Replace a result or event during a playback choice or PIN prompt. Keep playback and focus on the intended item. Exercise back and a superseding tune. Start from the existing Sports PIN and menu scenarios. |
| 3 | Chooser, cast, parental, external player | Compare presented picker tokens with indexed receiver choices in `stores/chooser.rs`. Replace the session before delivery. An old choice must never authorize or start a new session. |
| 4 | Playlists, organization, custom groups, EPG sources, guide assignment, inspection and repair, wizard | Reorder or delete a source during a pending edit. Verify the durable source identity and reject an obsolete reply. |
| 5 | Settings, remote editor, backup, device sync, updates | Cancel and reopen an import, pairing session or confirmation. Verify the original operation cannot overwrite its successor. |
| 6 | Player, media, multiview, PiP, player windows, rate matching, chrome, shared state | Trace a window close during a pending player action. Verify ownership and leases, preserve the mounted video surface and check on applicable hardware. |

## Decision after each review

1. Document the current owner and one reproducible failure or duplicated
   rule. Look for a smaller local fix. If existing tests already prove
   correct behavior and there is no maintenance problem, record that and
   stop for this feature.
2. Add a controlled test before changing the boundary. For a rule change,
   list the production files and decisions that must change today.
   Move eligibility and labels into portable presentation, capture the
   target in the front end, and keep admission and completion in runtime.
   Preserve the [dependency rules](../architecture.md#dependency-rules).
3. Repeat the same test and compare the same files and decisions. Include
   the coupling report with added and removed paths, required device runs,
   and any behavior change. Reject a move that only lowers a scanner count.
   Keep each change independently revertible.
4. Before expanding across features, compare three comparable real changes
   with their original implementations. Record implementation and review
   time, files edited, repeated rule edits, regressions and rework. Include
   migration time. Continue only where the correctness benefit or expected
   savings justify that cost. Keep renderer experiments separate so a
   language change cannot confound this comparison.
