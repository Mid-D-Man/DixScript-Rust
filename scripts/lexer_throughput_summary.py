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
DixScript / logos ratio (above 1.0 means DixScript is faster). When the run has them, the table
also has the compact scanner (`dixscript_compact`, `dixscript_compact_to_tokens`), and a second
report compares the six line and column strategies (`lc_*`, from the stand-in scanner in
benches/support/line_col_model.rs) as MB/s and as the change against tracking in the loop.
Older results without those functions still render.
"""

import json
import os
import sys
from pathlib import Path

# Always there: the original three.
BASE_FUNCTIONS = ["dixscript", "logos_spans", "logos_owned"]
# Present from the compact scanner on.
COMPACT_FUNCTIONS = ["dixscript_compact", "dixscript_compact_to_tokens"]
# The line and column study, in the order of the report.
LC_FUNCTIONS = [
    "lc_inline_20b",
    "lc_none_20b",
    "lc_none_12b",
    "lc_table_in_scan",
    "lc_table_pass",
    "lc_table_all_positions",
]
# Present from the `logos (stored)` column on; the report is made without it when it is missing.
OPTIONAL_FUNCTIONS = ["logos_stored"]
FUNCTIONS = BASE_FUNCTIONS + COMPACT_FUNCTIONS + OPTIONAL_FUNCTIONS + LC_FUNCTIONS
LABELS = {
    "dixscript": "DixScript",
    "dixscript_compact": "DixScript compact",
    "dixscript_compact_to_tokens": "compact + to_tokens",
    "logos_spans": "logos (spans)",
    "logos_owned": "logos (owned text)",
    "logos_stored": "logos (stored)",
    "lc_inline_20b": "inline, 20 B",
    "lc_none_20b": "none, 20 B",
    "lc_none_12b": "none, 12 B",
    "lc_table_in_scan": "table in scan",
    "lc_table_pass": "table pass",
    "lc_table_all_positions": "table + all positions",
}
INPUT_ORDER = ("small_10kb", "medium_100kb", "large_1mb", "elements_database",
               "string_heavy", "comment_heavy", "quickfuncs_heavy", "whitespace_heavy", "hex_heavy")
# What an input without a logos lexer is run with (the drop-in fixtures).
DIXSCRIPT_ONLY_FUNCTIONS = ["dixscript", "dixscript_compact", "dixscript_compact_to_tokens"]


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


def ordered(means):
    return [n for n in INPUT_ORDER if n in means] + sorted(n for n in means if n not in INPUT_ORDER)


def render(means, sizes, tokens):
    order = ordered(means)
    # The compact columns appear only when every input has them.
    present = [f for f in COMPACT_FUNCTIONS if all(f in means[n] for n in order)]
    # The stored column appears only when every input that has a logos lexer has it.
    with_logos = [n for n in order if "logos_spans" in means[n]]
    stored = bool(with_logos) and all("logos_stored" in means[n] for n in with_logos)
    cols = ["dixscript"] + present + ["logos_spans"] + (["logos_stored"] if stored else []) + ["logos_owned"]

    lines = ["## Lexer throughput: DixScript against logos", ""]
    lines.append("Mean time per run, 1 MB = 10^6 bytes. A ratio is DixScript speed divided by the "
                 "logos speed (above 1.0: DixScript is faster).")
    lines.append("")
    lines.append("### MB/s")
    lines.append("")
    ratio_heads = ["DixScript / logos (spans)"]
    if "dixscript_compact" in present:
        ratio_heads.append("compact / logos (spans)")
    if stored and "dixscript_compact" in present:
        ratio_heads.append("compact / logos (stored)")
    ratio_heads.append("DixScript / logos (owned)")
    lines.append("| Input | KB | " + " | ".join(LABELS[f] for f in cols) + " | " + " | ".join(ratio_heads) + " |")
    lines.append("|---|---:|" + "---:|" * (len(cols) + len(ratio_heads)))
    result = {}
    for name in order:
        nbytes = sizes.get(name)
        row = means[name]
        if not nbytes or any(f not in row for f in cols):
            continue
        speeds = {f: mb_per_s(nbytes, row[f]) for f in cols}
        r_spans = speeds["dixscript"] / speeds["logos_spans"]
        r_owned = speeds["dixscript"] / speeds["logos_owned"]
        ratios = [f"{r_spans:.2f}"]
        entry = {"bytes": nbytes, "mb_per_s": speeds, "mean_ns": {f: row[f] for f in cols},
                 "ratio_vs_logos_spans": r_spans, "ratio_vs_logos_owned": r_owned}
        if "dixscript_compact" in present:
            r_compact = speeds["dixscript_compact"] / speeds["logos_spans"]
            ratios.append(f"{r_compact:.2f}")
            entry["compact_ratio_vs_logos_spans"] = r_compact
            if stored:
                r_stored = speeds["dixscript_compact"] / speeds["logos_stored"]
                ratios.append(f"{r_stored:.2f}")
                entry["compact_ratio_vs_logos_stored"] = r_stored
        ratios.append(f"{r_owned:.2f}")
        lines.append(f"| {name} | {nbytes / 1000:,.0f} | " +
                     " | ".join(f"{speeds[f]:,.0f}" for f in cols) + " | " + " | ".join(ratios) + " |")
        result[name] = entry
    lines.append("")
    if tokens:
        lines.append("### Million tokens per second")
        lines.append("")
        lines.append("| Input | Tokens | " + " | ".join(LABELS[f] for f in cols) + " |")
        lines.append("|---|---:|" + "---:|" * len(cols))
        for name in order:
            if name not in result or name not in tokens:
                continue
            count = tokens[name]["dixscript_tokens"]
            same = count == tokens[name]["logos_tokens"]
            rates = {f: count / (means[name][f] * 1e-9) / 1e6 for f in cols}
            lines.append(f"| {name} | {count:,}{'' if same else ' (logos finds ' + str(tokens[name]['logos_tokens']) + ')'} | " +
                         " | ".join(f"{rates[f]:.1f}" for f in cols) + " |")
            result[name]["tokens"] = count
            result[name]["mtokens_per_s"] = rates
        lines.append("")
    lines.append("### Mean time per run")
    lines.append("")
    lines.append("| Input | " + " | ".join(LABELS[f] + " (µs)" for f in cols) + " |")
    lines.append("|---|" + "---:|" * len(cols))
    for name in order:
        if name in result:
            lines.append(f"| {name} | " + " | ".join(f"{means[name][f] / 1000:,.1f}" for f in cols) + " |")
    lines.append("")
    note = ("`logos (spans)` keeps only a kind and a span per token; `logos (owned text)` also "
            "copies the text of identifiers, strings, numbers and comments; DixScript builds "
            "line, column and owned text for every token.")
    if stored:
        note += (" `logos (stored)` keeps a kind and a span (12 bytes) per token in a `Vec`, which is what "
                 "`DixScript compact` does apart from line and column.")
    if present:
        note += (" `DixScript compact` keeps a kind, a span, a line and a column per token (20 bytes) "
                 "and copies no text; `compact + to_tokens` then builds the same tokens `DixScript` does.")
    lines.append(note)
    lines.append("")

    only = render_dixscript_only(means, sizes, tokens, order, result)
    if only:
        lines.extend(only)

    study = render_line_column(means, sizes, order)
    if study:
        report, study_result = study
        lines.extend(report)
        result["line_column_study"] = study_result
    return "\n".join(lines), result


def render_dixscript_only(means, sizes, tokens, order, result):
    """The inputs that have no logos column: the files in benches/fixtures/lexer/.

    They are run with DixScript's three functions only, because logos has no rule for some forms a
    real file uses (the prefixed constructors). Each one is added to `result` (with "dixscript_only":
    true) so the cross-runner report has its compact and compact + to_tokens ratios.
    """
    names = [n for n in order
             if n not in result and sizes.get(n) and all(f in means[n] for f in DIXSCRIPT_ONLY_FUNCTIONS)]
    if not names:
        return None
    funcs = DIXSCRIPT_ONLY_FUNCTIONS
    lines = ["## Inputs without a logos column", "",
             "Files from `dixscript/benches/fixtures/lexer/`, run with DixScript's three functions only "
             "(`logos` has no rule for some forms a real file uses). A ratio above 1.0 means the first is faster.",
             "", "### MB/s", "",
             "| Input | KB | " + " | ".join(LABELS[f] for f in funcs) + " | compact / DixScript | compact + to_tokens / DixScript |",
             "|---|---:|" + "---:|" * (len(funcs) + 2)]
    for name in names:
        nbytes = sizes[name]
        speeds = {f: mb_per_s(nbytes, means[name][f]) for f in funcs}
        r_compact = speeds["dixscript_compact"] / speeds["dixscript"]
        r_tokens = speeds["dixscript_compact_to_tokens"] / speeds["dixscript"]
        lines.append(f"| {name} | {nbytes / 1000:,.0f} | " + " | ".join(f"{speeds[f]:,.0f}" for f in funcs) +
                     f" | {r_compact:.2f} | {r_tokens:.2f} |")
        result[name] = {"bytes": nbytes, "dixscript_only": True, "mb_per_s": speeds,
                        "mean_ns": {f: means[name][f] for f in funcs}}
    lines.append("")
    with_tokens = [n for n in names if n in tokens and tokens[n].get("dixscript_tokens")]
    if with_tokens:
        lines.append("### Million tokens per second")
        lines.append("")
        lines.append("| Input | Tokens | " + " | ".join(LABELS[f] for f in funcs) + " |")
        lines.append("|---|---:|" + "---:|" * len(funcs))
        for name in with_tokens:
            count = tokens[name]["dixscript_tokens"]
            rates = {f: count / (means[name][f] * 1e-9) / 1e6 for f in funcs}
            lines.append(f"| {name} | {count:,} | " + " | ".join(f"{rates[f]:.1f}" for f in funcs) + " |")
            result[name]["tokens"] = count
            result[name]["mtokens_per_s"] = rates
        lines.append("")
    return lines


def render_line_column(means, sizes, order):
    """The line and column strategies as MB/s and as the change against tracking in the loop."""
    names = [n for n in order if sizes.get(n) and all(f in means[n] for f in LC_FUNCTIONS)]
    if not names:
        return None
    lines = ["## Line and column tracking", ""]
    lines.append("Six ways to produce line and column, run by one stand-in scanner (plain words, numbers, "
                 "strings, comments and symbols) so that the only difference between two columns is the "
                 "strategy. It is not the shipped scanner: read it as a comparison between strategies, "
                 "and check the shipped scanner's own row above.")
    lines.append("")
    lines.append("### MB/s")
    lines.append("")
    lines.append("| Input | KB | " + " | ".join(LABELS[f] for f in LC_FUNCTIONS) + " |")
    lines.append("|---|---:|" + "---:|" * len(LC_FUNCTIONS))
    result = {}
    for name in names:
        nbytes = sizes[name]
        speeds = {f: mb_per_s(nbytes, means[name][f]) for f in LC_FUNCTIONS}
        lines.append(f"| {name} | {nbytes / 1000:,.0f} | " +
                     " | ".join(f"{speeds[f]:,.0f}" for f in LC_FUNCTIONS) + " |")
        result[name] = {"mb_per_s": speeds}
    lines.append("")
    lines.append("### Change in time against tracking line and column in the loop")
    lines.append("")
    lines.append("Negative is faster than `inline, 20 B`.")
    lines.append("")
    others = LC_FUNCTIONS[1:]
    lines.append("| Input | " + " | ".join(LABELS[f] for f in others) + " |")
    lines.append("|---|" + "---:|" * len(others))
    for name in names:
        base = means[name]["lc_inline_20b"]
        change = {f: (means[name][f] / base - 1.0) * 100.0 for f in others}
        lines.append(f"| {name} | " + " | ".join(f"{change[f]:+.1f}%" for f in others) + " |")
        result[name]["change_vs_inline_percent"] = change
    lines.append("")
    lines.append("`inline, 20 B`: a 20-byte token with line and column tracked in the loop (what the compact "
                 "scanner does). `none, 20 B`: the same token with nothing tracked, so the difference is the cost "
                 "of tracking. `none, 12 B`: a 12-byte token, nothing tracked, the ceiling. `table in scan`: "
                 "12-byte tokens and a table of newline offsets filled by the scan. `table pass`: the table "
                 "built afterwards by one `memchr` pass. `table + all positions`: the table in scan, then a "
                 "position for every token, which is what turning every token into a rich token costs.")
    lines.append("")
    return lines, result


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
