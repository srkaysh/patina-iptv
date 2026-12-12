# Sports matching corpus

Run the runtime corpus scores, the XMLTV category check and the projection/recheck/backtest timing test from the repo root.

```sh
cargo test --locked -p iptv-runtime --lib matching_corpus_tests:: -- --nocapture
```

Each row passes a generated guide listing through the XMLTV parser and generated fixtures through the scoreboard parser. The test then runs the Sports projection and checks the published watch options against the labeled fixture, channel, source incarnation and airing start.

| Corpus | Cases and gate |
| --- | --- |
| [Frozen baseline](../crates/iptv-runtime/src/sports/fixture_links/matching-corpus.tsv) | Original recovery and zero-wrong-confirmation gate. |
| [Cross-league collisions](../crates/iptv-runtime/src/sports/fixture_links/matching-collisions.tsv) | Generated abstentions. A Confirmed option on any row fails the test. |
| [Title grammar](../crates/iptv-runtime/src/sports/fixture_links/matching-grammar.tsv) | Independently labeled match and abstain cases. Any unrecorded failure or change to a recorded failure fails the test. |
| [Guide candidates](../crates/iptv-runtime/src/sports/fixture_links/matching-candidates.tsv) | League-only and named candidates, rejections, original airing times and title access after full time. |
| [Core watch corpus](../crates/iptv-core/src/sports/watch-corpus.tsv) | Separate portable watch-status cases, run with `cargo test --locked -p iptv-core`. |

## Report coverage from a local profile

From the repository root on Linux, run:

```sh
cargo run --locked -p iptv-app --example sports_coverage -- nba nfl ncaaf premier-league
```

Omit the league keys to include every team-match league supported by the
fixture adapter, including paused leagues. League keys filter the printed
rows while all supported fixtures still participate in matching. The command
reads the default
desktop profile with its usual credential broker. To choose another profile,
pass `--profile DIRECTORY` before the league keys.

The report reads the saved guide and fetches only the public fixture schedule.
It covers the next four days in UTC. Each enabled playlist is identified by
its local numeric source ID. The three Watch columns count games once, with
Confirmed taking precedence over Possible. These columns use the existing
Sports projection with the fresh fixture sample, the saved parental policy,
and no session unlocks. Paused leagues can have explained
games even though Sports publishes no Watch options for them. Unresolved counts
listings. Listings with no established league appear on an `unattributed` row.

An `observed` schedule is a sample of fixtures returned by the public
scoreboard. Omitted fixtures or unsuccessful daily requests can reduce this
denominator. A dash marks an unavailable schedule. A `partial` guide may
have stale, missing or bounded listings, so zero explained games in that row
does not establish that the source carried zero games. A `partial` Watch
input means the all-source Sports projection could omit options, for example
when a playlist exhausts its global read budget. Explanations and unresolved
listings are relative to the observed schedule sample. An in-window game can
be explained by a matching listing that starts up to 29 minutes and 59 seconds
before the window when it starts on the half-hour boundary for that kickoff.
Unresolved listings are counted by their in-window starts.

## Matchup profiles

The league catalog selects the built-in guide grammar and kickoff timing.
Every shipped league uses the compatibility grammar. Under compatibility timing,
a listing can start within 15 minutes of kickoff in either direction, or up to 29
minutes and 59 seconds early on the preceding half-hour boundary. Premier League
keeps the 15-minute late tolerance and can verify a first-run listing up to an
hour early when both clubs identify one fixture and the published interval
contains kickoff. For listings more than 15 minutes early, Premier League
requires that interval even on the half-hour boundary.
Tests cover projection, recheck and backtest against the same generated fixtures.
Backtest uses the profile's bounds to check whether the schedule and listing
windows cover each case.

The compatibility grammar retains away-first local participant order, the
existing league prefixes, name decorations, and replay, studio and time-shift
exclusions. An `at` separator can express venue order. Neutral delimiters such
as `vs` and `v` leave the venue unspecified. A synthetic opt-in profile narrows
a reversed matchup only when an explicit competition, corroborating ordered
subtitle and known fixture roles agree. Conflicting venue order under that
profile can rule out the sole candidate. The shipped grammar leaves this
narrowing disabled, including for the recorded reversed-fixture cases. A
fixture source needs verified venue semantics before using the opt-in,
including a way to identify neutral sites with designated home and away teams.
Premier League declares a home-first display preference for a future display
consumer and still uses the shared guide grammar.

To run the report against generated inputs:

```sh
cargo test --locked -p iptv-runtime --features test-support --test it \
  coverage_report_counts_games_without_changing_the_sports_snapshot -- --nocapture
```

## Regenerate the collisions

```sh
python3 tools/make-sports-collision-corpus.py
python3 tools/make-sports-collision-corpus.py --check
```

The generator keeps the frozen cross-league rows and adds within-FBS cases. It uses the team tables referenced by [the Patina league catalog](../crates/iptv-core/src/sports/leagues.rs). It selects cross-league pairs with equal or similar full names, shared places, shared mascots, or matching aliases or initials. Similar full names have a folded character similarity ratio of at least 0.82 using Python's `SequenceMatcher`. Each pair gets fictional display names and two directions. The listing substitutes the other league's team for one side of the sole fresh fixture. The shared name or code remains visible in the title. Exact full-name collisions carry an explicit league hint to distinguish otherwise identical titles.

The generated cases exercise full-name collisions. The grammar file also covers the effect of supplementing full names with provider-supplied location and mascot aliases. Both use fictional teams, channels, and guide and schedule records.

## Add a title grammar case

Use `confirmed` for an exact live watch option and `abstain` when the evidence should yield no Confirmed options. The `away` and `home` columns accept `full name|short name|location|mascot|abbreviation`. Append a sixth field with a synthetic ESPN team ID to exercise provider-scoped identities. For a named non-team competition, put the schedule label in `away` and leave `home` empty. For an individual tennis draw, use both columns for the scheduled players. Listings start at 2030-03-17 17:47 UTC plus the row's offset in minutes.

Use `ordinary` for one fresh fixture. The scenarios in the test can add overlapping candidates, such as `other-gender`, `other-league:<key>`, `reverse-fixture`, `doubleheader` or `other-session:<label>`. Keep the target based on the title and schedule. Enter `-` in `known_failure` unless the case demonstrates an engine gap:

| Known failure | Current result |
| --- | --- |
| `missed` | The required fixture was never confirmed. |
| `wrong` | The matcher confirmed an option the case forbids. |
| `missed+wrong` | The matcher missed the required fixture and confirmed a different option. |

When the engine fixes a gap, replace the failure marker with `-`. Use the case ID and the reported fixture league to trace unexpected confirmations.

## Provenance

The negative-pair generation approach and title grammar inventory were adapted from Teamarr's matching suite at revision `b31a2c9`, licensed under AGPL-3.0. [Teamarr](https://github.com/Pharaoh-Labs/teamarr)

The grammar cases cover supported adaptations of its live-status, league-hint, title cleanup, dates, separators, team identity, college gender, All-Star, Formula 1, and tennis tests. MMA, cricket, rugby and other racing series have no corresponding Patina schedule catalog entries. Formula 2 and field hockey appear as exclusion cases where their titles might be confused with cataloged sports. Teamarr-specific settings, cache behavior, learned date formats and custom extraction APIs are outside the guide-title corpus.
