#!/usr/bin/env python3
"""
Summarise the `lexer_vs_logos` Criterion run as throughput tables.

Usage:
  python3 scripts/lexer_throughput_summary.py [criterion_dir] [--out PREFIX]

  criterion_dir  where Criterion wrote its output (default: $CARGO_TARGET_DIR/criterion,
                 else ./target/criterion)
  --out PREFIX   write PREFIX.md and PREFIX.json (default: lexer-throughput)

Reads, for every `lexer_vs_logos/<input>/<function>`:
  new/benchmark.json   the throughput (bytes per iteration)
  new/estimates.json   the mean time per iteration, in nanoseconds
and `lexer_vs_logos_meta.json` (byte and token counts per input, written by the benchmark).

Prints a Markdown report to stdout; when $GITHUB_STEP_SUMMARY is set, appends it there too.
Output: MB/s (1 MB = 10^6 bytes) and million tokens per second for each lexer, and the
DixScript / logos ratio (above 1.0 means DixScript is faster).
"""

import json
import os
import sys
from pathlib import Path

FUNCTIONS = ["dixscript", "logos_spans", "logos_owned"]
LABELS = {
    "dixscript": "DixScript",
    "logos_spans": "logos (spans)",
    "logos_owned": "logos (owned text)",
}


def load_json(path):
    with open(path, "r", encoding="utf-8") as handle:
        return json.load(handle)


def collect(criterion_dir):
    """{input: {function: mean_ns}}, {input: bytes}"""
    means, sizes = {}, {}
    for bench in sorted(criterion_dir.glob("*/*/new/benchmark.json")):
        meta = load_json(bench)
        group = meta.get("group_id", "")
        if not group.startswith("lexer_vs_logos/"):
            continue
        name = group.split("/", 1)[1]
        function = meta.get("function_id")
        estimates = bench.parent / "estimates.json"
        if not estimates.exists() or function not in FUNCTIONS:
            continue
        means.setdefault(name, {})[function] = load_json(estimates)["mean"]["point_estimate"]
        throughput = meta.get("throughput") or {}
        if "Bytes" in throughput:
            sizes[name] = throughput["Bytes"]
    return means, sizes


def mb_per_s(nbytes, mean_ns):
    return nbytes / (mean_ns * 1e-9) / 1e6


def render(means, sizes, tokens):
    order = [n for n in ("small_10kb", "medium_100kb", "large_1mb", "elements_database",
                         "string_heavy", "comment_heavy", "quickfuncs_heavy", "whitespace_heavy")
             if n in means] + sorted(n for n in means if n not in (
                 "small_10kb", "medium_100kb", "large_1mb", "elements_database",
                 "string_heavy", "comment_heavy", "quickfuncs_heavy", "whitespace_heavy"))
    lines = ["## Lexer throughput: DixScript against logos", ""]
    lines.append("Mean time per run, 1 MB = 10^6 bytes. Ratio is DixScript speed divided by the "
                 "logos speed (above 1.0: DixScript is faster).")
    lines.append("")
    lines.append("### MB/s")
    lines.append("")
    lines.append("| Input | KB | " + " | ".join(LABELS[f] for f in FUNCTIONS) +
                 " | DixScript / logos (spans) | DixScript / logos (owned) |")
    lines.append("|---|---:|" + "---:|" * (len(FUNCTIONS) + 2))
    result = {}
    for name in order:
        nbytes = sizes.get(name)
        row = means[name]
        if not nbytes or any(f not in row for f in FUNCTIONS):
            continue
        speeds = {f: mb_per_s(nbytes, row[f]) for f in FUNCTIONS}
        r_spans = speeds["dixscript"] / speeds["logos_spans"]
        r_owned = speeds["dixscript"] / speeds["logos_owned"]
        lines.append(f"| {name} | {nbytes / 1000:,.0f} | " +
                     " | ".join(f"{speeds[f]:,.0f}" for f in FUNCTIONS) +
                     f" | {r_spans:.2f} | {r_owned:.2f} |")
        result[name] = {"bytes": nbytes, "mb_per_s": speeds,
                        "mean_ns": {f: row[f] for f in FUNCTIONS},
                        "ratio_vs_logos_spans": r_spans, "ratio_vs_logos_owned": r_owned}
    lines.append("")
    if tokens:
        lines.append("### Million tokens per second")
        lines.append("")
        lines.append("| Input | Tokens | " + " | ".join(LABELS[f] for f in FUNCTIONS) + " |")
        lines.append("|---|---:|" + "---:|" * len(FUNCTIONS))
        for name in order:
            if name not in result or name not in tokens:
                continue
            count = tokens[name]["dixscript_tokens"]
            same = count == tokens[name]["logos_tokens"]
            rates = {f: count / (means[name][f] * 1e-9) / 1e6 for f in FUNCTIONS}
            lines.append(f"| {name} | {count:,}{'' if same else ' (logos finds ' + str(tokens[name]['logos_tokens']) + ')'} | " +
                         " | ".join(f"{rates[f]:.1f}" for f in FUNCTIONS) + " |")
            result[name]["tokens"] = count
            result[name]["mtokens_per_s"] = rates
        lines.append("")
    lines.append("### Mean time per run")
    lines.append("")
    lines.append("| Input | " + " | ".join(LABELS[f] + " (µs)" for f in FUNCTIONS) + " |")
    lines.append("|---|" + "---:|" * len(FUNCTIONS))
    for name in order:
        if name in result:
            lines.append(f"| {name} | " + " | ".join(f"{means[name][f] / 1000:,.1f}" for f in FUNCTIONS) + " |")
    lines.append("")
    lines.append("`logos (spans)` keeps only a kind and a span per token; `logos (owned text)` also "
                 "copies the text of identifiers, strings, numbers and comments; DixScript builds "
                 "line, column and owned text for every token.")
    lines.append("")
    return "\n".join(lines), result


def main(argv):
    out_prefix = "lexer-throughput"
    args = []
    it = iter(argv[1:])
    for arg in it:
        if arg == "--out":
            out_prefix = next(it)
        else:
            args.append(arg)
    if args:
        criterion_dir = Path(args[0])
    else:
        criterion_dir = Path(os.environ.get("CARGO_TARGET_DIR", "target")) / "criterion"
    if not criterion_dir.is_dir():
        print(f"no Criterion output at {criterion_dir}", file=sys.stderr)
        return 1
    means, sizes = collect(criterion_dir)
    if not means:
        print(f"no lexer_vs_logos results under {criterion_dir}", file=sys.stderr)
        return 1
    meta_path = criterion_dir / "lexer_vs_logos_meta.json"
    tokens = load_json(meta_path) if meta_path.exists() else {}
    report, result = render(means, sizes, tokens)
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
