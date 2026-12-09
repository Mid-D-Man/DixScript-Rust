# mdix-lsp

The language server. It keeps the owned AST and the token stream of each open document and
answers requests from them (hover, completion, rename and so on). It depends on `dixscript` by
path and stays on the owned tree, not the arena `Document`. This file records the changes made to
its source files for the lexer speed pass; the files it lists had no section before.

## Modules

### `analyzer.rs`

**What it does:** Pipeline runner (tokenizer first): tokenizes, parses and analyzes a document for the language server.

**Decisions:**
- The five token variants that carry text (`Identifier`, `String`, `StringSingle`, `InterpolatedString`, `Comment`) hold a `TokenText` instead of a `String`. Where this file needs a `String` it takes `.to_string()`; where a test builds a token it uses `"text".into()`. See "Fixes and Problems: the lexer allocates less" in compiler.md.

### `features/call_hierarchy.rs`

**What it does:** Call hierarchy provider for QuickFuncs.

**Decisions:**
- The five token variants that carry text (`Identifier`, `String`, `StringSingle`, `InterpolatedString`, `Comment`) hold a `TokenText` instead of a `String`. Where this file needs a `String` it takes `.to_string()`; where a test builds a token it uses `"text".into()`. See "Fixes and Problems: the lexer allocates less" in compiler.md.

### `features/code_lens.rs`

**What it does:** Code lenses (reference counts and similar) over a document.

**Decisions:**
- The five token variants that carry text (`Identifier`, `String`, `StringSingle`, `InterpolatedString`, `Comment`) hold a `TokenText` instead of a `String`. Where this file needs a `String` it takes `.to_string()`; where a test builds a token it uses `"text".into()`. See "Fixes and Problems: the lexer allocates less" in compiler.md.

### `features/completions.rs`

**What it does:** Completion provider.

**Decisions:**
- The five token variants that carry text (`Identifier`, `String`, `StringSingle`, `InterpolatedString`, `Comment`) hold a `TokenText` instead of a `String`. Where this file needs a `String` it takes `.to_string()`; where a test builds a token it uses `"text".into()`. See "Fixes and Problems: the lexer allocates less" in compiler.md.

### `features/document_highlights.rs`

**What it does:** Document-highlight provider: all occurrences of the symbol under the cursor in the current file.

**Decisions:**
- The five token variants that carry text (`Identifier`, `String`, `StringSingle`, `InterpolatedString`, `Comment`) hold a `TokenText` instead of a `String`. Where this file needs a `String` it takes `.to_string()`; where a test builds a token it uses `"text".into()`. See "Fixes and Problems: the lexer allocates less" in compiler.md.

### `features/goto_definition.rs`

**What it does:** Go-to-definition provider.

**Decisions:**
- The five token variants that carry text (`Identifier`, `String`, `StringSingle`, `InterpolatedString`, `Comment`) hold a `TokenText` instead of a `String`. Where this file needs a `String` it takes `.to_string()`; where a test builds a token it uses `"text".into()`. See "Fixes and Problems: the lexer allocates less" in compiler.md.

### `features/hover.rs`

**What it does:** Hover provider.

**Decisions:**
- The five token variants that carry text (`Identifier`, `String`, `StringSingle`, `InterpolatedString`, `Comment`) hold a `TokenText` instead of a `String`. Where this file needs a `String` it takes `.to_string()`; where a test builds a token it uses `"text".into()`. See "Fixes and Problems: the lexer allocates less" in compiler.md.

### `features/references.rs`

**What it does:** Find-all-references provider.

**Decisions:**
- The five token variants that carry text (`Identifier`, `String`, `StringSingle`, `InterpolatedString`, `Comment`) hold a `TokenText` instead of a `String`. Where this file needs a `String` it takes `.to_string()`; where a test builds a token it uses `"text".into()`. See "Fixes and Problems: the lexer allocates less" in compiler.md.

### `features/rename.rs`

**What it does:** Rename provider (prepareRename and rename).

**Decisions:**
- The five token variants that carry text (`Identifier`, `String`, `StringSingle`, `InterpolatedString`, `Comment`) hold a `TokenText` instead of a `String`. Where this file needs a `String` it takes `.to_string()`; where a test builds a token it uses `"text".into()`. See "Fixes and Problems: the lexer allocates less" in compiler.md.

### `features/signature_help.rs`

**What it does:** Signature-help provider: parameter hints inside a function call.

**Decisions:**
- The five token variants that carry text (`Identifier`, `String`, `StringSingle`, `InterpolatedString`, `Comment`) hold a `TokenText` instead of a `String`. Where this file needs a `String` it takes `.to_string()`; where a test builds a token it uses `"text".into()`. See "Fixes and Problems: the lexer allocates less" in compiler.md.

## Fixes and Problems

### Fixes and Problems: the lexer allocates less

`TokenType::Identifier`, `String`, `StringSingle`, `InterpolatedString` and `Comment` now carry a
`TokenText` (a read-only `String` that derefs to `str`) instead of a `String`. The language server
read these as `String` in 104 places across 16 files; 27 lines needed an edit (a `.clone()` that
became `.to_string()`, or a `.to_string()` in a test that became `.into()`), all in the ten files
above. `cargo check -p mdix-lsp --all-targets` passes on a current Rust; it was not run on 1.75,
because `mdix-lsp` depends on `time` 0.3.47. See the entry of the same name in compiler.md.
