# dixscript: DLM

## Modules

### `Compressor/mod.rs`

**What it does:** Declares the DLM compressor modules and re-exports them. Gzip
(`GzipCompressor`, `CompressionLevel`) is the only codec and sits behind
`dlm-compressor`. `compressor_trait.rs` is always compiled.

**Decisions:**
- bzip2 and lzma were removed instead of staying behind features. Nobody used them,
  `lzma-rust2` alone set the declared Rust floor (1.85, with `bzip2` at 1.82), and
  together they put 10 more crates in the default build (counted from the lockfile:
  `bzip2` and `libbz2-rs-sys` are 2, `lzma-rust2` and the `sha2` 0.11 chain it pulls
  are 8).
- `bzip2_compressor.rs` and `lzma_compressor.rs` are deleted.

### `dlm_pipeline_executor.rs`

**What it does:** Runs the forward pipeline at compile time (auditor start, then
compressor, then encryptor, then auditor finalize). `create_compressor` picks the
codec for a `DCompressor` subtype.

**Decisions:**
- The bzip2 and lzma arms of `create_compressor` return a "no longer supported"
  error in every build. The analyzer rejects these files earlier, so the arms are a
  backstop for callers that skip analysis.
- **`execute` and `execute_document` run one pipeline over a private `Tree`.** `execute` takes an
  owned `DixScript`, `execute_document` an arena `Document`, and both call `execute_tree`. The
  pipeline reads three things from the tree: the `@DLM` section, the security section, and a copy
  for the Enhanced auditor to hold. `Tree` answers those three for either form, so a document is
  never exported.
- **The security section is the one thing that is written back.** An encryptor needs a valid
  security section, and the tree is given the default one when it has none. For a document the
  small section is exported, passed to `ensure_valid_security_section` and imported back into the
  arena; the rest of the document is not touched. For an owned tree the code is what it was.
- **The auditor gets a copy made at the moment it is created,** as before: a module list that puts
  the encryptor before the auditor hands the auditor a tree that already has the default security
  section. A document copy is a clone of the arena's vectors, which cost 8.6M instructions on
  `elements_database.mdix` against 18.5M for the owned tree's clone.

### `Auditor/auditor_trait.rs`

**What it does:** The `IAuditor` trait every auditor implements.

**Decisions:**
- **`start_audit_document` is a default method.** It exports the document and calls
  `start_audit`, so an auditor written against the owned tree keeps working and nothing has to
  implement the new method. An auditor that does not read the tree overrides it, as both built-in
  auditors do.

### `Auditor/diy_auditor.rs`

**What it does:** The simple auditor: records the compilation in the audit file.

**Decisions:**
- **`start_audit` and `start_audit_document` call one private `start`.** The audit never reads the
  tree, only the bytes it is handed, so the two entry points are the same code.

### `Auditor/enhanced_auditor.rs`

**What it does:** The auditor that snapshots the compiled tree into the audit file and compares it
with the snapshot of the compilation before.

**Decisions:**
- **`AuditedTree` is the tree the auditor holds, owned or a document.** It answers what the
  comparisons read (the config, DLM and enums sections and the entry counts of `@DATA` and
  `@SECURITY`) and packs itself for the snapshot (`pack` or `pack_document`). `EnhancedAuditor::new`
  takes an owned tree and `new_document` a document; both go through the crate-private
  `from_tree`, which the executor uses.
- **The previous snapshot is read back in the form of the current tree:** `unpack` for an owned
  tree, `unpack_document` for a document. This is the first production caller of
  `unpack_document`.
- **The comparisons compare counts, not trees,** as they did: `@DATA` and `@SECURITY` differ when
  their entry counts do. The three summaries the owned code writes for the edits the tests make
  (a changed count reads as `1 modified`, a dropped section as `1 deleted`, an unchanged tree as
  `2 added` because the snapshot has no `@DLM` section) were recorded from the unchanged code and
  are what the tests assert.

### `Auditor/mod.rs`

**What it does:** Declares the auditors and re-exports them.

**Decisions:**
- **`AuditedTree` is re-exported to the crate only** (`pub(crate)`), for the executor. It is not
  public API.

### `dlm_reverse_executor.rs`

**What it does:** Reverses the pipeline at load time (decryptor, then decompressor).
The key file records the compression algorithm as a string and `create_decompressor`
maps it to a codec.

**Decisions:**
- `"bzip2"` and `"lzma"` are still recognized so an old key file gets a specific
  message (read it with dixscript 1.0.0 and re-compress with gzip) and not the
  generic "unknown compression algorithm" error.

### `dlm_section_analyzer.rs`

**What it does:** Semantic validation of the `@DLM` section: module types, subtypes,
duplicates, ordering, security notes.

**Decisions:**
- `DLMModuleSubtype::Bzip2` and `Lzma` stay in the AST, the parser and the keyword
  tables, so a file that names them still parses. They are no longer in the valid
  compressor set. The analyzer reports error `DLM004` (`REMOVED_MODULE_SUBTYPE`) at
  the module's position and suggests `DCompressor.gzip`. That is a clearer failure
  than an unknown-keyword error, and it works in builds with `dlm` off because the
  analyzer is always compiled.
- `VersionControl/version_constraints.rs` is version-aware: bzip2 and lzma are valid
  modules for language version 1.0.0 and invalid for 2.0.0, where the version check
  reports that they were removed. Its `SupportedDLMModules` list, which tooling reads,
  is `["gzip"]`, and a new `RemovedDLMModules` entry names the two codecs. See
  [compiler.md](compiler.md) for the language version.

### `binary_serialization_benchmark.rs`

**What it does:** Compares the DixScript binary format with bincode, postcard and
MessagePack on encode speed and compressed size.

**Decisions:**
- Compressed size and the compression pipeline group cover gzip only now. The bench no
  longer declares `required-features`.

**Tests:** none for this file. Run it with `cargo bench -p dixscript --bench
binary_serialization_benchmark`.

### `Compressor/gzip_compressor.rs`

**What it does:** GZIP compression implementation.

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `Encryptor/aes128_encryptor.rs`

**What it does:** AES-128-GCM encryption implementation (MEDIUM security, faster).

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `Encryptor/aes256_encryptor.rs`

**What it does:** AES-256-GCM encryption implementation (HIGH security, recommended).

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `Encryptor/chacha20_encryptor.rs`

**What it does:** ChaCha20-Poly1305 encryption implementation (HIGH security, modern).

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `Encryptor/xor_encryptor.rs`

**What it does:** XOR cipher implementation (LOW security - obfuscation only).

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `KeyManagement/argon2_kdf.rs`

**What it does:** Argon2id Key Derivation Function.

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `KeyManagement/key_file_manager.rs`

**What it does:** Key file manager that creates and reads `.mdix.key` files.

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `dlm_module_base.rs`

**What it does:** Base functionality for all DLM modules.

**Decisions:**
- Adds `log_info_with`, `log_debug_with`, `log_verbose_with` and `log_warning_with`, gated exactly like the eager forms (`is_debug_enabled`, `is_verbose_enabled`) and adding the same `[module]` prefix.
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

## Compatibility and follow-ups

- This ships in 2.0.0, a breaking release, so the `bzip2-support` and `xz-support`
  features are removed outright and not kept as stubs. A downstream manifest that names
  either one stops resolving.
- The crate version is not changed in this drop. The Create version branch workflow
  sets it, and it only rewrites each crate's own `version`, never a dependency
  requirement. `mdix-lua` and `mdix-java` declare
  `dixscript = { path = "../dixscript", version = "1.0.0" }`, which stops resolving
  once the local crate is 2.0.0, so those two requirements need bumping in the same
  change as the version branch.
- `mdix-wasm`, `mdix-cli`, `mdix-lsp`, `mdix-ffi` and `mdix-python` resolve the
  published dixscript 1.0.0, which still has both codecs. Their codec-specific
  material should change when each one moves to the release that carries this
  change: `mdix-wasm/tests/dlm_compression.rs` (the bzip2 and lzma cases),
  `mdix-lsp/src/features/completions.rs` and `hover.rs` (codec lists and the
  "not on wasm32" text), the fixtures `mdix_files/tests/dlm/02_bzip2.mdix` and
  `03_lzma.mdix` with their two entries in `tools/run_edge_case_tests.py`, and the
  feature list in the `mdix-wasm/Cargo.toml` comment. `mdix-java` and `mdix-lua` use
  the local path and have no codec references.
- `Cargo.lock` still lists the removed crates until it is regenerated. A build
  without `--locked` prunes them by itself, and the Sync Cargo.lock workflow does it
  on demand.

## Verification

- Built and tested on Rust 1.75.0: `cargo check -p dixscript --all-targets` (also with
  `--no-default-features`) and `cargo test -p dixscript`, which passes 545 unit tests,
  160 integration tests and 2 doc tests, including the four version-manager tests.
- Not run here: the wasm32 build, the fuzz job and the other workspace members. Those
  stay with CI.

## Fixes and Problems

### `Compressor/mod.rs`
- The module comment said all three compressors build on every target. It now
  describes gzip only.

### `dlm_pipeline_executor.rs`
- The old "compiled without the feature" error told users to rebuild with a feature
  that no longer exists. Replaced by the "no longer supported" message.
- The executor, the auditors and the loader's two DLM paths read the `Document` instead of an owned
  copy of it. Measurements, checks and what was found are in `compiler.md`, entry "Fixes and
  Problems: the DLM pipeline and the Enhanced auditor read the Document".

### `Auditor/enhanced_auditor.rs`
- **Found, not changed: the snapshot is never read back.** The auditor writes the snapshot as
  `ast_snapshot="..."` inside the quoted `changes_summary`, and `RE_AST_SNAPSHOT` looks for
  `ast_snapshot -> "..."`, so no audit file the auditor writes gives the next compilation a previous
  tree. Every compilation records `Initial compilation`, and the comparisons never run from a real
  audit file. The tests reach them by adding the snapshot in the form the pattern reads.

### `dlm_reverse_executor.rs`
- Same as above for the decompressor.

### `binary_serialization_benchmark.rs`
- The bench could not compile without the two codec features. It now compiles in every
  configuration.
