#!/usr/bin/env python3
"""Count how headless steps ended, from the settle rows of the test audit.

Run the scenarios with IPTV_TEST_STABILITY_DIR=<dir> and
IPTV_TEST_SETTLE_AUDIT=1 (clocks only) or =probe. Then:

    python3 tools/ci/settle-exit-report.py <dir> [--top N] [--json]

Each row is one step of one scenario. Its `exit` is one of:
  idle          the engine said it was idle (or the step was too fast for the
                quiet fallback, which waits 100 ms)
  quiet         the engine was busy and no batch came for 100 ms (needs probe;
                basis probe_busy, or probe_unanswered when it did not answer)
  limit         the 2 s limit ended the step (an action that spends no time
                outside its settle took 2 s or more)
  undetermined  100 ms to 2 s, and no probe: slow idle or quiet fallback; or a
                gesture (drag, scroll, long_press) over 2 s, whose own frames
                take real time before the final settle (basis gesture_time)
With the probe, `busy after` counts the steps (of any exit) after which the
engine answered not idle at once: an idle step that is still followed by work.
`unanswered` counts the steps whose probe got no answer within 50 ms: the
engine was still busy (counted apart from `busy after`, which was answered).

=probe CHANGES THE RUN. It sends the engine a flush as each step returns, which
makes the engine run work queued for it (the clock does not move), and the next
step's start waits up to 50 ms for the answer. Use it to collect data, never to
prove that a fix works; `=1` only reads clocks and sends nothing. Only the end
of each step is classified: `long_press` and `drag` settle more than once, and
an early quiet exit in the middle of such a step is not seen.
Rows hold the action name and the scenario only; no UI text.
"""
import argparse
import collections
import json
import sys
from pathlib import Path

EXITS = ("idle", "quiet", "limit", "undetermined")


def read_rows(paths):
    """Yields the settle rows of every .jsonl file under `paths`."""
    files = []
    for path in paths:
        path = Path(path)
        files.extend(sorted(path.rglob("*.jsonl")) if path.is_dir() else [path])
    for file in files:
        with open(file, encoding="utf-8") as lines:
            for number, line in enumerate(lines, 1):
                line = line.strip()
                if not line:
                    continue
                try:
                    row = json.loads(line)
                except json.JSONDecodeError as err:
                    raise SystemExit(f"{file}:{number}: not JSON: {err}")
                if isinstance(row, dict) and row.get("section") == "settle":
                    if row.get("exit") not in EXITS:
                        raise SystemExit(f"{file}:{number}: unknown exit {row.get('exit')!r}")
                    yield row


def summarize(rows):
    total = collections.Counter()
    busy = collections.Counter()
    unanswered = collections.Counter()
    by_action = collections.defaultdict(collections.Counter)
    by_scenario = collections.defaultdict(collections.Counter)
    for row in rows:
        total[row["exit"]] += 1
        if row.get("probe_busy") is True:
            busy[row["exit"]] += 1
            by_scenario[row["scenario"]]["busy_after"] += 1
        if row.get("probe_unanswered") is True:
            unanswered[row["exit"]] += 1
            by_scenario[row["scenario"]]["unanswered"] += 1
        by_action[row["action"]][row["exit"]] += 1
        by_scenario[row["scenario"]][row["exit"]] += 1
    return total, by_action, by_scenario, busy, unanswered


def top(by_scenario, exit_name, count):
    ranked = [(name, c[exit_name]) for name, c in by_scenario.items() if c[exit_name]]
    ranked.sort(key=lambda item: (-item[1], item[0]))
    return ranked[:count]


def render(total, by_action, by_scenario, busy, unanswered, count):
    steps = sum(total.values())
    out = [f"steps: {steps} in {len(by_scenario)} scenarios", ""]
    out.append("| exit | steps | share | busy after | unanswered |")
    out.append("|---|---:|---:|---:|---:|")
    for name in EXITS:
        share = f"{100 * total[name] / steps:.2f}%" if steps else "-"
        out.append(f"| {name} | {total[name]} | {share} | {busy[name]} | {unanswered[name]} |")
    out += ["", "| action | steps | " + " | ".join(EXITS) + " |", "|---|---:|" + "---:|" * len(EXITS)]
    for action in sorted(by_action):
        c = by_action[action]
        out.append(f"| {action} | {sum(c[e] for e in EXITS)} | " + " | ".join(str(c[e]) for e in EXITS) + " |")
    for name in ("quiet", "limit", "undetermined", "busy_after", "unanswered"):
        ranked = top(by_scenario, name, count)
        out += ["", f"top {len(ranked)} scenarios by {name} steps", "| scenario | steps | of its steps |", "|---|---:|---:|"]
        for scenario, n in ranked:
            out.append(f"| {scenario} | {n} | {sum(by_scenario[scenario][e] for e in EXITS)} |")
    return "\n".join(out)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("paths", nargs="+", help="audit directories or .jsonl files")
    parser.add_argument("--top", type=int, default=20, help="scenarios listed per exit (default 20)")
    parser.add_argument("--json", action="store_true", help="print the counts as JSON")
    args = parser.parse_args(argv)
    total, by_action, by_scenario, busy, unanswered = summarize(read_rows(args.paths))
    if not total:
        print("no settle rows: set IPTV_TEST_SETTLE_AUDIT and IPTV_TEST_STABILITY_DIR", file=sys.stderr)
        return 1
    if args.json:
        print(json.dumps({
            "total": {e: total[e] for e in EXITS},
            "busy_after": {e: busy[e] for e in EXITS},
            "unanswered": {e: unanswered[e] for e in EXITS},
            "actions": {a: {e: c[e] for e in EXITS} for a, c in sorted(by_action.items())},
            "scenarios": {s: {e: c[e] for e in (*EXITS, "busy_after", "unanswered")} for s, c in sorted(by_scenario.items())},
        }, indent=1))
    else:
        print(render(total, by_action, by_scenario, busy, unanswered, args.top))
    return 0


if __name__ == "__main__":
    sys.exit(main())
