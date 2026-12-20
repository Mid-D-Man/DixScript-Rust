#!/usr/bin/env python3
"""
Put the legs of one `lexer-throughput.yml` run side by side.

Usage:
  python3 scripts/lexer_throughput_compare.py LEGS_DIR [--out PREFIX] [--expected N]

  LEGS_DIR     where the per-leg artifacts were downloaded: every directory that holds a
               `runner.json` (written by the workflow) and a `lexer-throughput.json` (written by
               scripts/lexer_throughput_summary.py) is one leg
  --out PREFIX write PREFIX.md and PREFIX.json (default: cross-runner)
  --expected N the number of legs the run planned; a warning says so when fewer have results

Prints a Markdown report to stdout; when $GITHUB_STEP_SUMMARY is set, appends it there too.

Why: the absolute MB/s of one run depend on the machine the runner landed on (the shared runners
come with different CPUs), so a single run cannot say whether a change in the lexer moved a number
or the machine did. The ratio columns (compact / logos, DixScript / logos, compact / DixScript) move
much less. This report shows every ratio for every runner, the median over the runners and the
spread (largest over smallest), so a change that is the same on every runner can be told from one
that is a runner's own.
"""

import json
import os
import sys
from pathlib import Path

# (key, title, how to read it from one input's entry, number format)
METRICS = [
    ("compact_vs_logos_spans", "compact / logos (spans): above 1.0, the compact scan is faster than logos",
     lambda e: e.get("compact_ratio_vs_logos_spans"), "{:.2f}"),
    ("compact_vs_logos_stored", "compact / logos (stored): above 1.0, the compact scan is faster than logos keeping a kind and a span per token",
     lambda e: e.get("compact_ratio_vs_logos_stored"), "{:.2f}"),
    ("full_vs_logos_spans", "DixScript / logos (spans)",
     lambda e: e.get("ratio_vs_logos_spans"), "{:.2f}"),
    ("full_vs_logos_owned", "DixScript / logos (owned text): the like-for-like comparison",
     lambda e: e.get("ratio_vs_logos_owned"), "{:.2f}"),
    ("compact_vs_full", "compact / DixScript: how much faster the compact scan is than the full scanner",
     lambda e: _ratio(e, "dixscript_compact", "dixscript"), "{:.2f}"),
    ("compact_to_tokens_vs_full", "compact + to_tokens / DixScript: above 1.0, the route that builds the same tokens beats the full scanner",
     lambda e: _ratio(e, "dixscript_compact_to_tokens", "dixscript"), "{:.2f}"),
    ("full_mbps", "DixScript MB/s", lambda e: _speed(e, "dixscript"), "{:,.0f}"),
    ("compact_mbps", "compact MB/s", lambda e: _speed(e, "dixscript_compact"), "{:,.0f}"),
    ("logos_spans_mbps", "logos (spans) MB/s", lambda e: _speed(e, "logos_spans"), "{:,.0f}"),
    ("logos_stored_mbps", "logos (stored) MB/s", lambda e: _speed(e, "logos_stored"), "{:,.0f}"),
]


def _speed(entry, function):
    return (entry.get("mb_per_s") or {}).get(function)


def _ratio(entry, top, bottom):
    a, b = _speed(entry, top), _speed(entry, bottom)
    if a is None or not b:
        return None
    return a / b


def load_json(path):
    with open(path, "r", encoding="utf-8") as handle:
        return json.load(handle)


def find_legs(root):
    """Every directory under `root` with a runner.json and a lexer-throughput.json."""
    legs = []
    for runner_path in sorted(root.rglob("runner.json")):
        results_path = runner_path.parent / "lexer-throughput.json"
        if not results_path.exists():
            print(f"skipping {runner_path.parent}: no lexer-throughput.json", file=sys.stderr)
            continue
        info = load_json(runner_path)
        results = {k: v for k, v in load_json(results_path).items() if isinstance(v, dict) and "mb_per_s" in v}
        if not results:
            print(f"skipping {runner_path.parent}: no inputs in lexer-throughput.json", file=sys.stderr)
            continue
        legs.append({"info": info, "results": results})
    legs.sort(key=lambda leg: (leg["info"].get("name", ""), int(leg["info"].get("attempt", 1))))
    # one name, one leg: no suffix; the same name more than once: name#attempt
    counts = {}
    for leg in legs:
        counts[leg["info"].get("name", "?")] = counts.get(leg["info"].get("name", "?"), 0) + 1
    for leg in legs:
        name = leg["info"].get("name", "?")
        leg["id"] = name if counts[name] == 1 else f"{name}#{leg['info'].get('attempt', 1)}"
    return legs


def median(values):
    values = sorted(values)
    n = len(values)
    if n == 0:
        return None
    mid = n // 2
    return values[mid] if n % 2 else (values[mid - 1] + values[mid]) / 2


def input_order(legs):
    order = []
    for leg in legs:
        for name in leg["results"]:
            if name not in order:
                order.append(name)
    return order


def render(legs, expected):
    lines = []
    if expected and len(legs) < expected:
        lines.append(f"> **Only {len(legs)} of {expected} planned legs have results.** "
                     "A leg that failed or was cancelled is missing from every table below.")
        lines.append("")
    lines.append("## Runners")
    lines.append("")
    lines.append("| Leg | CPU | vCPU | OS | Rust | Features |")
    lines.append("|---|---|---:|---|---|---|")
    for leg in legs:
        info = leg["info"]
        lines.append(f"| {leg['id']} | {info.get('cpu') or 'unknown'} | {info.get('vcpus', '')} | "
                     f"{info.get('os', '')} {info.get('arch', '')} | {info.get('rustc', '')} | "
                     f"{info.get('features') or 'none'} |")
    order = input_order(legs)
    metrics = {}
    for key, title, read, fmt in METRICS:
        table = {}
        for name in order:
            row = {}
            for leg in legs:
                entry = leg["results"].get(name)
                value = read(entry) if entry else None
                if value is not None:
                    row[leg["id"]] = value
            if row:
                table[name] = row
        if not table:
            continue
        metrics[key] = table
        lines.append("")
        lines.append(f"## {title}")
        lines.append("")
        head = ["Input"] + [leg["id"] for leg in legs]
        if len(legs) > 1:
            head += ["median", "spread"]
        lines.append("| " + " | ".join(head) + " |")
        lines.append("|---|" + "---:|" * (len(head) - 1))
        for name in order:
            row = table.get(name)
            if not row:
                continue
            cells = [fmt.format(row[leg["id"]]) if leg["id"] in row else "n/a" for leg in legs]
            if len(legs) > 1:
                values = list(row.values())
                spread = max(values) / min(values) if min(values) else None
                cells += [fmt.format(median(values)), f"{spread:.2f}x" if spread else "n/a"]
            lines.append(f"| {name} | " + " | ".join(cells) + " |")
    result = {
        "legs": [dict(leg["info"], id=leg["id"]) for leg in legs],
        "metrics": metrics,
    }
    return "\n".join(lines) + "\n", result


def main(argv):
    out_prefix = "cross-runner"
    expected = 0
    args = []
    it = iter(argv[1:])
    for arg in it:
        if arg == "--out":
            out_prefix = next(it)
        elif arg == "--expected":
            expected = int(next(it))
        else:
            args.append(arg)
    if len(args) != 1:
        print(__doc__, file=sys.stderr)
        return 2
    root = Path(args[0])
    if not root.is_dir():
        print(f"no such directory: {root}", file=sys.stderr)
        return 1
    legs = find_legs(root)
    if not legs:
        print(f"no leg with results under {root}", file=sys.stderr)
        return 1
    report, result = render(legs, expected)
    print(report)
    Path(out_prefix + ".md").write_text(report, encoding="utf-8")
    Path(out_prefix + ".json").write_text(json.dumps(result, indent=2), encoding="utf-8")
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as handle:
            handle.write(report + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
