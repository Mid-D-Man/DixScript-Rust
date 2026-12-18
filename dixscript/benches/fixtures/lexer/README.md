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

## The files that are here

Copied from the repo owner's other repositories. `.msx` and `.mxui` files are DixScript source with
another extension; they are renamed to `.mdix` because the loader reads only `.mdix`.

| File | Where it comes from | Bytes | Tokens |
|---|---|---:|---:|
| `msx_all.mdix` | the 50 distinct (by content) `.msx` files of `Mid-D-Man/msx` at `3ba346a`, in path order, one after the other | 197,363 | 32,448 |
| `msx_aurora_emblem.mdix` | `examples/aurora_emblem.msx`, the file with the most bare `#rrggbb` colors (62) | 18,578 | 4,123 |
| `msx_anim_motion_path.mdix` | `examples/anim_motion_path.msx`, the largest `.msx` file, mostly numbers | 25,113 | 3,910 |
| `msx_mid_qr_k.mdix` | `examples/mid-qr-k.msx`, 20 KB in 228 tokens | 20,114 | 228 |
| `mxui_all.mdix` | the 8 `.mxui` files of `Mid-D-Man/mid-engine` at `4ea20f4` | 9,674 | 1,992 |

The compact scanner reads every token of all five without falling back to the full scanner (no
token is stored as `Rich`).
