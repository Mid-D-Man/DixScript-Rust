# Lexer bench fixtures

Drop `.mdix` files here and `lexer_vs_logos` (`cargo bench -p dixscript --bench lexer_vs_logos`, or
the `Lexer throughput (DixScript vs logos)` workflow) runs them as extra inputs, with nothing else
to change.

- A file `mxui.mdix` becomes the input `fixture_mxui`. Characters other than letters, digits, `_`
  and `-` in the file name become `_`. Only `*.mdix` files directly in this folder count.
- Each fixture is timed with three functions: `dixscript` (the full scanner), `dixscript_compact`
  and `dixscript_compact_to_tokens`. There is no `logos` column and no line and column stand-in:
  `logos` has no rule for some forms a real file uses (the prefixed constructors `t:(`, `b:(`,
  `r:(`), so there is nothing to compare the file with. The run summary lists them in the table
  `Inputs without a logos column`, and the cross-runner report has their `compact + to_tokens /
  DixScript` ratio.
- `cargo test -p dixscript --test lexer_logos_parity` checks that the compact scanner returns
  exactly what `tokenize` returns on every file here, so a fixture that the compact scanner
  handles differently fails that test before it is timed.
- An empty file or one that is not valid UTF-8 is skipped (the bench prints why on stderr).
- Keep each file under a few hundred KB: the bench runs each function for several seconds per
  fixture.
