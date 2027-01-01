# Changelog

All notable changes to the `dixscript` crate are documented here.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
versioning follows [Semantic Versioning](https://semver.org/).

For a snapshot of the *current* public API shape (not a log of changes to
it), see [`APICATALOG.md`](./APICATALOG.md) instead.

This covers the `dixscript` core crate only. The CLI (`mdix-cli`), FFI
bindings, and per-language wrappers (WASM/Python/C#/Go/Java/Lua/PHP) are
separate, independently-versioned packages in this same workspace with
their own release history.

## [2.0.0] — Unreleased

Breaking release.

### Added

- Feature `simd-lexer` (off by default): the compact lexer scans identifiers 16 bytes at a time with SSE2 on x86_64. Other targets are unchanged (a NEON version was slower on Arm). Output is unchanged.
- Benchmark `lexer_classes`: each token class against logos.

- **`DixLoader::compile_to_document` and `compile_to_document_from_str`** return the arena `Document`
  that the compile pipeline builds: the enhanced `@QUICKFUNCS` section, the resolved `@DATA` with its
  numeric arrays homogenized, the `@ENUMS` section with the imported enums the data referenced, and
  every other section as parsed. `compile_to_resolved_ast` and `compile_to_resolved_ast_from_str`
  are these two followed by one `export`, and return what they always did.
- **`ValueResolver::with_document_product(&mut Document)`** makes the document the result of value
  resolution: the resolved data stays in its arena, the imported enums are merged into its `@ENUMS`,
  no owned data is exported and `ValueResolutionResult::resolved_ast` is `None`. `with_document` and
  `new` behave as before.
- **`homogenize_document` and `homogenize_document_data`** run the numeric-array pass over a
  `Document`'s data (or a `DocData` and its arena) and report whether anything changed.
  `homogenize_data_section` is the same walk behind the owned signature.
- **`Compiler::AST::arena`**, an index arena for the `Value`, `Expression` and
  `QuickFuncStatement` family: `Arena`, the node types `ValueNode`, `ExprNode` and `StmtNode`
  (40, 48 and 48 bytes, against 144, 160 and 384 for the owned types), and lossless
  `import_*` and `export_*` between an owned tree and the arena, and the handles `ValueRef`,
  `ExprRef` and `StmtRef` (`Arena::value_ref` and friends) whose `Display` and `Debug` print
  exactly what the owned types print and whose `==` compares trees structurally, across
  arenas. `arena::Document` is the arena-resident form of a whole `DixScript`
  (`Document::from_owned`, `Document::export`, structural `==`), with `Doc*` twins of the five
  sections that hold values, each with its own `from_owned` and `export`. `Arena::alloc_value_list`,
  `alloc_expr_list`, `alloc_prop_list`, `alloc_stmt_list`, `alloc_str_list` and `alloc_case_list`
  store a run of ids (or names, or cases) for a parser that builds a list node by node, and
  `alloc_case` stores a switch's default case. `Arena::append` copies one arena onto the end of another and returns an `ArenaOffsets`, which the `shifted` method of each `Doc*` section applies to move the section with it. `GeneralParser::parse_document` parses a file into one `Document` by appending the arenas of the section parsers in source order, and each section parser has `parse_section_doc` and `into_arena` for it. `GeneralParser::parse` is `parse_document` followed by one export. `Document` implements
  `Display`, and `Arena::display` pairs a `Doc*` section with its arena as an `ArenaDisplay` that
  prints; both print exactly what the owned types print. All five section parsers (`@SECURITY`, `@RAW`, `@SCHEMA`, `@DATA` and `@QUICKFUNCS`) build their values in an arena and export the finished section,
  with their public interfaces unchanged; the rest of the compiler still uses the owned types. It
  is the first piece of the arena AST described in `docs/dixscript/arena-ast.md`.
- **`GeneralSemanticAnalyzer::with_document`**, which gives the analyzer the arena form of the file it
  is analyzing, and **`RawSectionAnalyzer::analyze_doc`**, which checks `@RAW` blocks through an
  `Arena`. `DocRawBlock::id` and `DocRawBlock::format` read a block's `meta_data` as
  `RawBlock::id` and `format` do. The `@RAW` analyzer is the first consumer to read a `Document`;
  `DixLoader` parses into one and passes it to the analyzer. Diagnostics are unchanged, and
  `RawSectionAnalyzer::analyze` keeps its signature.
- **`SecuritySectionAnalyzer::analyze_doc`** and **`SchemaSectionAnalyzer::analyze_doc`**, which check
  `@SECURITY` and `@SCHEMA` (with the `@DATA` section it constrains) through an `Arena`, and
  **`DocSchemaField::path_string`**. `GeneralSemanticAnalyzer::with_document` now covers these two
  sections as well as `@RAW`. `analyze` and `SchemaSectionAnalyzer::validate_resolved` keep their
  signatures and copy their input into a scratch arena, so `DixLoader`'s post-resolution schema check
  copies the resolved `@DATA` section. Diagnostics are unchanged.
- **`DataSectionAnalyzer::analyze_doc`**, which checks `@DATA` through an `Arena`, and the four arena
  entry points of `TypeInferenceVisitor` (`infer_type_from_value_id`, `infer_type_from_expression_id`,
  `infer_element_type_from_value_id` and `infer_element_type_from_expression_id`), which give the
  answers of their owned twins for the same tree. `Arena::value_ids`, `expr_ids` and `stmt_ids` visit
  every node. `GeneralSemanticAnalyzer::with_document` now covers `@DATA` as well, and
  `DataSectionAnalyzer::analyze` keeps its signature. Diagnostics, indexes and symbol table entries
  are unchanged.
- **`QuickFuncsSectionAnalyzer::analyze_doc`**, which checks `@QUICKFUNCS` through an `Arena`, and the
  arena entry points of the call collector and the cycle detector (`FunctionCallCollector::analyze_function_doc`,
  `CycleDetectionValidator::validate_function_calls_doc` and `get_execution_order_doc`).
  `GeneralSemanticAnalyzer::with_document` now covers `@QUICKFUNCS` as well, and the owned entry points
  keep their signatures. Diagnostics, qualified identifier resolutions and registered functions are unchanged.
- **`QuickFunctionsAstEnhancer::enhance_doc`**, which enhances `@QUICKFUNCS` through an `Arena`
  (parameter defaults and qualified identifier resolution), the arena entry points of the resolver
  (`QualifiedIdentifierResolver::resolve_statement_list`, `resolve_statement_id` and
  `resolve_expression_id`), and `GeneralAstEnhancer::with_document`, which makes the enhancer read the
  `@QUICKFUNCS` section from a `Document` and copy only the enhanced section into the tree it returns.
  The owned entry points (`QuickFunctionsAstEnhancer::enhance`, `QualifiedIdentifierResolver::resolve_statement`,
  `resolve_statements` and `resolve_expression`, and `GeneralAstEnhancer::enhance` without a document)
  keep their signatures and give the same result. `TypeSystemManager::synthetic_parameter_default` is the
  default `apply_defaults_to_parameters` gives a typed parameter, now shared with the arena enhancer.
  The loader keeps the `Document` through stage 6 and passes it to the enhancer.
- **`TypeInferenceVisitor`'s owned entry points are wrappers.** `infer_type_from_value`,
  `infer_type_from_expression`, `infer_element_type_from_value` and `infer_element_type_from_expression`
  keep their signatures and results, and now copy their argument into a scratch arena and call the
  `_id` entry points. The code that walked the owned tree is gone, and the public items of
  `type_inference_visitor.rs` have rustdoc with examples.
- **`GeneralSemanticAnalyzer::with_document` now covers `@IMPORTS`, `@ENUMS` and `@DLM`** as well, so
  every section the analyzer looks at is read from the document when one is attached. They are the same
  owned types in both trees, so the results do not change for a file the loader produces. For a
  document and an owned tree that disagree, the `@DLM` of the document decides whether an encryptor
  needs a `@SECURITY` section.
- **`ImportsResolver` parses each imported file to a `Document`** and gives it to the semantic analyzer
  and the enhancer, as the loader does for the main file. Its entry points keep their signatures and
  results; `resolve_imports`, which takes trees the caller parsed, still analyzes them through the owned
  entry points.
- **`VersionConstraints::validate_script_doc(&Document)`** validates a file held as a `Document` and gives
  the same result as `validate_script` for it; the orchestrator's version phase calls it when a document is
  attached. `TypeSystemManager::validate_doc_quick_function_signature` is the arena form of the signature
  check.
- **`ValueResolver::with_document(&mut Document)`** gives the first three phases of value
  resolution (enum pre-resolution, the data context and the call finder) the document the file was
  parsed into. They then read the document's `@DATA` in its arena instead of a copy of the owned data
  section, and the loader passes the document it already holds. Without one, `ValueResolver::new` and
  the other constructors work as before, and the owned data is copied once for the three phases.
- **`ASTWalker::find_all_in(&Arena, &DocData)`** is the arena entry of the call finder.
  `find_all(&DataSection)` stays and copies the section into a scratch arena.
- **Quickfunction execution reads the arena.** `FunctionInterpreter::register_functions(&mut self,
  &mut Arena, &[QuickFunction])` copies the functions it can call (the local ones and every function
  of every imported namespace) into the arena once, and `execute_data_call` runs a call found in
  `@DATA` with the arena and the call's argument list. `execute` takes the already evaluated
  arguments as `CallArgs { values, wrap, position }`; `Wrap::Data` and `Wrap::Body` name the two
  conversions the two call paths always used (a tuple stays a tuple, cut to six items, or becomes an
  array). `DocQuickFunction::from_owned(&mut Arena, &QuickFunction)` copies one function in, and
  `ExecutionContext::with_capacity` sizes the root scope.
- **`BinaryPacker::pack_document`, `BinaryUnpacker::unpack_document` and `BinaryDocumentResult`** pack
  an arena `Document` and unpack into one without an owned tree. They read and write the same bytes
  and fail with the same errors as `pack` and `unpack`, which keep their signatures and their code.
  Under them are `ValueEncoder::encode_node`, `ValueDecoder::decode_node`,
  `DataSectionWriter::write_document_section`, `SecuritySectionWriter::write_document_section`,
  `DataSectionReader::read_document_section` and `SecuritySectionReader::read_document_section`.
- **`DLMPipelineExecutor::execute_document`, `IAuditor::start_audit_document` and
  `EnhancedAuditor::new_document`** run the DLM pipeline and the Enhanced auditor on an arena
  `Document`. `start_audit_document` is a default method that exports the document and calls
  `start_audit`, so existing `IAuditor` implementations keep working. `execute`, `start_audit` and
  `EnhancedAuditor::new` keep their signatures and their code.
- **`DixData::from_document`** builds the runtime view of an arena `Document` without exporting it.
  It gives what `from_ast` gives for the exported document and does not consume the document;
  `from_ast` keeps its signature and its code.

- **`DixConverter::to_hashmap_document`, `to_mdix_document`, `to_json_document`,
  `to_json_flat_document` and `to_toml_document`** (the last with `toml-support`) convert an arena
  `Document` without exporting it. Each gives what the method of the same name without the suffix
  gives for `document.export()`; those keep their signatures and behaviour. `to_mdix_document` with
  `inline_enum_values` set exports once, because that option rewrites an owned tree.
- **`ErrorManager::would_log(level)` and the lazy logging forms `log_debug_with`, `log_info_with`,
  `log_warning_with` and `log_error_with`.** A lazy form takes a closure and runs it only when the
  line would be written (output enabled and the level not below the filter), so a message built
  with `format!` is no longer built and thrown away. The line written is the line the eager form
  writes. `BinarySerializationContext` (`log_debug_with`, `log_info_with`, `log_verbose_with`) and
  `DLMModuleBase` (`log_info_with`, `log_debug_with`, `log_verbose_with`, `log_warning_with`) have
  the same forms with the same gates as their eager ones.
- **`TokenText` and the `fast-lexer` feature.** `TokenText` is the text a token carries: a read-only
  string that derefs to `str` and prints like a `String`. With `fast-lexer` (off by default) text of up
  to 22 bytes is stored inside the token, which removes the allocation for almost every identifier;
  it contains one small `unsafe` block, documented where it is. Output is identical with and without
  the feature.
- **`benches/lexer_vs_logos.rs`, `tests/lexer_logos_parity.rs`, `scripts/lexer_throughput_summary.py` and
  the workflow `lexer-throughput.yml`.** The lexer's throughput next to a `logos` lexer for the same
  tokens, a test that keeps the two finding the same tokens, and a manual workflow that writes MB/s and
  tokens/s tables. `logos` 0.15 is a new dev-dependency (0.16 needs Rust 1.80; 0.15.1 builds on 1.75). The workflow takes
  a `runners` input (Linux, Windows and macOS, x64 and Arm) and a `repeat` input, runs one job per
  machine, and `scripts/lexer_throughput_compare.py` lines the machines up in one report.

- **`Tokenizer::tokenize_compact` and `CompactTokens`.** The lexer can return a stream of 20-byte
  `RawToken`s (a kind, a byte span, a line, a column and a section, no text copied, no number parsed)
  instead of a `Vec<Token>`; `CompactTokens::to_tokens()` returns exactly what `tokenize()` returns,
  on every input of the test suite. `CompactTokens`, `RawKind` and `RawToken` are exported from
  `Compiler::Core::Tokenizer`. A string with an escape is compact too (`RawKind::StringEscaped`,
  `StringSingleEscaped`); `CompactTokens::string_value` returns the text of a string with its escapes
  processed. So are numbers with an `f` suffix or an exponent, dates, timestamps and hex colors
  (`RawKind::Float`, `ScientificNotation`, `Date`, `Timestamp`, `HexColor`), and block comments,
  backtick strings and `$` strings (`RawKind::InterpolatedString`; a block comment is a `Comment`
  and a backtick string a `String`, as in the full scanner), hex and binary numbers, long numbers
  and numbers with `_` separators, prefixed constructors and section headers (`RawKind::Long`,
  `IntegerWide`, `DoubleSeparated`, `HexInteger`, `HexLong`, `BinaryInteger`, `BinaryLong`,
  `BlobConstructor`, `TupleConstructor`, `RegexConstructor`, `Section`).
- **The line and column study in `lexer_vs_logos`.** `dixscript_compact` and
  `dixscript_compact_to_tokens` next to the existing functions, and six `lc_*` functions per input
  (`benches/support/line_col_model.rs`) that compare six ways of producing line and column on a
  stand-in scanner. `lexer-throughput.yml` has an input, `line_column_study`, for the six.
  `tests/lexer_logos_parity.rs` checks that all of it does the same work.
- **Drop-in fixtures and a `hex_heavy` input for the lexer bench.** The `.mdix` files in
  `dixscript/benches/fixtures/lexer/` are run by `lexer_vs_logos` as inputs named
  `fixture_<file name>` with DixScript's three functions only (`logos` has no rule for the prefixed
  constructors a real file uses). `scripts/lexer_throughput_summary.py` reports them in a table of
  their own and keeps them in its JSON, so the cross-runner report has their compact and
  compact + to_tokens ratios. A generated `hex_heavy` input (hex and binary numbers with and
  without `L`, hex colors) joins the other eight inputs, with `logos` columns.
  `tests/lexer_logos_parity.rs` checks the loader, and that the compact scanner agrees with
  `tokenize` on every fixture and on a sample of hex, binary, long, separated and constructor forms.
  Five files from the `msx` and `mid-engine` repositories are there to start with.
- **A `logos (stored)` column in the lexer benchmark.** `logos` keeping a kind and a span (12 bytes) per
  token in a `Vec`, which is what `DixScript compact` does apart from line and column, next to the
  existing `logos (spans)` (keeps nothing, `black_box` on every token) and `logos (owned text)`; the
  summary has the column and a ratio `compact / logos (stored)`, the cross-runner report the same.
  The column is optional, so older output renders as before. `tests/lexer_logos_parity.rs` checks
  that the function returns the tokens that are counted.
- **A unit test for the compact route in the testing mode.** `compact_testing_mode_tests` in `lexer.rs`:
  the mode (`is_testing`, which is `cfg!(test)`) cannot be switched on from a file under `tests/`, so
  nothing compared the `static_calls`, `prefixed_constructors` and metadata that `to_tokens` hands on
  with the full scanner's. It does, and fails if either list is dropped.
- **`tests/lexer_compact.rs`**, and the compact scanner checked against `tokenize` in
  `tests/lexer_golden.rs`.

### Removed
- `VersionConstraints::with_forward_compat`, `is_valid_value_type`, `is_valid_default_value`,
  `is_valid_type_annotation`, `requires_advanced_mode`, `is_valid_function_type`,
  `is_valid_static_method_call`, `is_valid_instance_method_call`, `is_valid_dix_function_call`,
  `validate_quick_function_signature` and `validate_data_entry`. None had a caller in the workspace;
  `is_valid_type_annotation` returned true for any argument.
- `VersionManager::validate_script_features`, `supports_feature_control`, `supports_dual_parsers`,
  `get_recommended_parser` and `get_current_version` (use `current_version`).
- `ValidationResult::warnings` and `detected_version`, which nothing ever set.
- **`DCompressor.bzip2` and `DCompressor.lzma`.** gzip is the only DLM
  compression codec. The `bzip2` and `lzma-rust2` dependencies are gone
  (10 fewer crates in the default build). A file that names either codec
  now fails analysis with a `DLM004` "no longer supported" error, and a key
  file that records one fails to decompress with the same kind of message.
  The `bzip2-support` and `xz-support` Cargo features are removed too, so a
  `features = [...]` list that names either one no longer resolves. Files
  written by 1.0.0 with these codecs can still be read with 1.0.0.
- `binary_serialization_benchmark` compares gzip only.
- Three private functions of `ValueResolver` that nothing called, `resolve_call_arguments`,
  `resolve_expr_to_dix` and `resolve_value_to_dix` (about 240 lines).
- The owned `try_value_to_dix` of `ValueResolver` (private, about 110 lines), replaced by the arena
  version in `data_context.rs`.
- `ValueResolutionResult::original_ast` (a public field, so a breaking change): the clone of the whole
  AST that `ValueResolver::resolve` took before it started. Nothing in the workspace read it.
- The owned write-back of `ValueResolver` (nine private functions, 250 lines: the index of call
  positions, the path and search helpers and `value_position`), replaced by the arena version in
  `write_back.rs`.
- The owned phase 5 of `ValueResolver` (334 lines: the identifier walk over entries and values),
  replaced by the arena version in `identifier_resolution.rs`.
- `ResolutionRecord::arguments` (a public field, so a breaking change): the `Debug` text of each
  argument expression, built for every call attempt and read by nothing in the workspace.
- `FunctionRegistry` (a map of function definitions that nothing built or read; it was only
  re-exported) and `ValueResolver::convert_dix_value_to_value` (a public function; the resolver no
  longer turns results into literal nodes to pass them to the interpreter). The copy of a function's
  whole tree that the interpreter took for every call, and the one `unsafe` pointer cast in the
  interpreter, are gone with them.
- The private `DixLoader::compile_source` and `compile_source_from_bytes`. `load_text` and
  `load_from_str` no longer export a compiled document, which left them without a caller.
- `SectionReaders/imports_section_reader.rs` and `SectionWriters/imports_section_writer.rs`. Neither
  was declared in the `mod.rs` of its folder, so neither was compiled; nothing referred to them,
  and the binary format has no imports section.
- **Two private logging helpers with no caller left**: `ConfigSectionHandler::log_warning` and
  `KeyResolver::log_debug`. Their call sites use the lazy forms now.

### Performance

- **Six of the eight section parsers read compact tokens directly** (`@DLM`, `@ENUMS`, `@IMPORTS`,
  `@SCHEMA`, `@RAW`, `@SECURITY`), so no `Token` is built for them. An enums-heavy file parses about
  20 percent faster; data-heavy files are unchanged until `@QUICKFUNCS` and `@DATA` follow.
- Compiling is faster: the parser reads the compact tokens and builds each section's tokens once (about 8 percent faster on the chemistry database with its imports, 11 percent with cold memory, 20 percent fewer bytes allocated). Output is unchanged.

- Line breaks and indentation are skipped faster: on CI, lexing is 2 to 10 percent faster on x64 Linux and 3 to 6 percent on x64 Windows, and about the same or slightly faster on ARM.

- The compact lexer reads dates and timestamps in less than half the time, `f` floats in 40 percent less, hex colors in about 35 percent less, arithmetic signs in about 20 percent less and hex integers slightly faster; whole files are up to 9 percent faster. All targets.

- **The loader without the owned tree.** Callgrind, debug build, instructions, `elements_database.mdix`,
  against the entry below (the document product alone): `compile_to_resolved_ast` 1,384,068,710 to
  1,332,499,315 (-3.73 percent), `load_text` 2,050,106,154 to 1,969,093,730 (-3.95), compile, pack and
  unpack 1,803,266,881 to 1,751,758,423 (-2.86) and compile and convert 2,185,142,582 to
  2,133,261,786 (-2.37). Against the tree before either change (the four figures of the entry
  below, first column) that is -3.38, -3.71, -2.60 and -2.14 percent. In the first run the saving is
  the export after the parse (20.8M), the enhancer's copy of the main file's tree (15.5M) and the
  drops of the two owned trees that no longer exist (15.4M), 51.7M against 51.6M measured; the
  other 29.4M of `load_text` is the clone in `determine_dlm_behavior` (18.2M, down to 753
  instructions) and the drop of the clone (about 10M), with 0.6M in `DixData::from_ast`. Release builds,
  wall-clock time and the files that are not this one were not measured.
- **Imported files in the arena.** The same measurement against the entry above: `compile_to_resolved_ast`
  1,332,499,315 to 1,327,400,148 (-0.38 percent), `load_text` 1,969,093,730 to 1,964,519,408 (-0.23),
  compile, pack and unpack 1,751,758,423 to 1,747,178,820 (-0.26) and compile and convert
  2,133,261,786 to 2,128,736,010 (-0.21): the exports of the four imported files (1.8M), the
  enhancer's clones of them (1.3M) and the owned trees they left (1.3M). Against the tree before the
  document became the product the four are -3.75, -3.94, -2.85 and -2.35 percent.
- **The loader's document product, measured alone.** Callgrind, debug build, instructions,
  `elements_database.mdix` (the largest corpus file), before against after: `compile_to_resolved_ast`
  1,379,063,569 to 1,384,068,710 (+0.36 percent), `load_text` 2,045,040,003 to 2,050,106,154 (+0.25),
  compile, pack and unpack 1,798,519,641 to 1,803,266,881 (+0.26) and compile and convert
  2,180,013,393 to 2,185,142,582 (+0.24). The resolver no longer exports the resolved data into an
  owned tree (32.1M instructions) and the document's own export at the end takes about the same
  share back; the difference is the arena homogenizer, 6.87M against 1.86M for the owned one in a
  debug build. The export at stage 4, the clone the enhancer makes and the owned tree the resolver
  still takes are what a later change removes. Release builds, wall-clock time and peak memory were
  not measured.
- Lambdas no longer copy their whole definition (body, statements and captured variables) every
  time they are called or passed: the interpreter shares the registry entry. A generated script of
  500 calls with block-bodied lambdas runs 18.7 percent fewer instructions and one of 3,000 calls with
  larger lambdas 29.1 percent fewer (debug build, prepare and resolve); a script with a few lambdas
  gains about 2 percent, and one with none is unchanged.
- Value resolution no longer builds a `Debug` string for every argument of every call it records: the
  whole pipeline (debug build, prepare and resolve) is 5.6 percent cheaper on the largest corpus file,
  4.1 to 4.6 percent on two others, and unchanged on files with few calls.
- Value resolution's remaining-identifier pass no longer builds a formatted path string and clones an
  entry for every node it visits: on the largest corpus file its cost fell from about 146M to 16M
  instructions, and the whole pipeline (debug build, prepare and resolve) is 2.3 to 9.8 percent
  cheaper than before the arena migration of value resolution on the five files measured.
- **Parser reservations are capped.** The section parsers sized the Vec for every nested
  call argument list, array, object and statement block from the length of the whole token
  stream. Those reservations are now capped at 16 elements; the one vector that holds a
  whole section keeps its full estimate. Compiling `elements_database.mdix` (445 KB)
  requests 159 MB instead of 7.50 GB, and its parse stage takes about 30 to 45 percent
  less time. Output is unchanged. A new test, `parser_alloc_budget`, guards the figure.

- **Value resolution is linear in the number of resolved calls.** Writing each resolved
  call back into the data tree searched the whole tree for the call's position, so a 4x
  larger input took 16x as long in that step. Positions are now indexed once. Compiling
  `elements_database.mdix` (445 KB, debug mode off) takes about a third of the time it did,
  and a 32x scaled input takes about a sixth. Output is unchanged. A new test,
  `value_resolution_scaling`, guards the growth rate.
- Calling a quickfunction no longer copies the function's whole tree and drops the copy: the functions
  are copied into the arena once and a call takes a pointer. On the largest corpus file, whose 2,596
  calls are all calls of imported functions, the whole pipeline (debug build, prepare and resolve,
  callgrind instruction counts) is 6.6 percent cheaper, and the call path itself 32 percent; on
  two other corpus files 9.4 and 3.8 percent. The three generated lambda scripts run 2.8, 15.3 and 14.2
  percent fewer instructions on top of the earlier sharing of lambda entries, and the two smallest
  files are unchanged. A script's execution scopes are sized for their parameters, and an object literal
  is built directly in the map the value holds. Release builds, wall-clock time and peak memory were
  not measured.
- **`DixLoader::compile_with_dlm_from_str` packs the compiled `Document`** instead of exporting it,
  cloning the exported tree and packing the clone. On `elements_database.mdix` (debug build, callgrind
  instructions) it is 1,542,687,433 to 1,483,678,615, which is 3.83 percent fewer.
- **A source with a compressor, an encryptor or an auditor no longer exports or clones the tree,**
  on `compile_with_dlm_from_str` and on `load_text`: the executor and the Enhanced auditor read the
  `Document`. On `elements_database.mdix` with gzip and aes256 (debug build, callgrind instructions)
  the in-memory path is 2,724,230,459 to 2,699,619,820 (0.90 percent fewer), and 1.15 percent fewer
  with the Enhanced auditor; `load_text` is 0.64 and 1.07 percent fewer. The compressor, the
  encryptors and the audit file I/O are not tree work and did not change.
- **`DixLoader::load_text` and `load_from_str` no longer export the compiled document** to an owned
  tree for `DixData`: they call `DixData::from_document`. On `elements_database.mdix` (debug build,
  callgrind instructions) `load_text` is 1,964,587,111 to 1,936,773,110, which is 1.42 percent fewer;
  `load_from_str` is 1.2 to 1.6 percent fewer on the sources measured. The decompile paths were
  measured with `unpack_document` and `from_document` too and did not drop beyond noise, so they
  still use `unpack` and `from_ast`.

- **The converters read the Document.** On `elements_database.mdix` (debug build, callgrind
  instructions) the document methods are 1.87 percent fewer than `to_json` over the exported tree
  (1,505,990,895 to 1,477,829,936), 1.63 percent for `to_json_flat`, 1.54 percent for `to_toml` and
  4.10 percent for `to_mdix` (1,430,195,087 to 1,371,587,148, which also skips the clone of the
  data section that `to_mdix` makes). The output is the same bytes. The owned methods did not move.
- **`merge_files` and `merge_files_weighted` are about a third cheaper.** They compile their
  sources with a silent loader instead of one that writes every log line to stderr. On
  `elements_database.mdix` merged with a small file the debug instruction count goes from
  3,161,594,890 to 2,047,077,511 (-35.3 percent), and merged with a copy of itself from 5,754,429,979
  to 3,539,542,534 (-38.5 percent); the merged entries are the same.
- **Log messages are built only when they will be written.** 456 calls of the form
  `log_*(&format!(..))` in 60 files built their `String` before the manager looked at the enabled
  flag and the level filter, so a silent loader, and every Debug line under the default Info
  filter, paid for each message and dropped it. They use the lazy forms now. Compiling
  `elements_database.mdix` with its four imports (release build, callgrind): 436.2M instructions
  to 316.7M (-27.4 percent); `format!` went from 126.4M (29.0 percent) to 24.9M.
- **The config splitter and the section packer move tokens instead of cloning them.**
  `split_config_tokens` and the parser's `advance` cloned every token, which is one allocation for
  every identifier, string and comment. The same compile: 316.7M to 294.1M (-7.1 percent). Both
  changes together: 436.2M to 294.1M (-32.6 percent). Release wall-clock on a noisy machine,
  `compile_to_document`, minimum of 60 runs, three alternating runs: 53.1, 53.8 and 53.7 ms
  before, 42.1, 45.3 and 46.1 ms after (about -17 percent).
- **The lexer is about 40 percent cheaper.** First-byte dispatch, a `match` for the reserved words
  instead of a `phf` lookup, no second UTF-8 validation of text spans for `&str` input, short
  paths in `skip_whitespace`, positions updated once per identifier or number, numbers parsed in
  place, an exact one-division path for plain decimals, and a cheaper section-context update. The
  token stream is unchanged. Tokenizing `elements_database.mdix` (release, callgrind): 40.9M to
  23.9M instructions (-41.5 percent); wall-clock 3.3 ms to 2.1 ms. The full compile of the same
  file: 294.1M to 278.7M.
- **The lexer is a further 20 percent cheaper with `fast-lexer`.** Tokenizing `elements_database.mdix`
  (release, callgrind): 23.9M instructions to 19.1M; the default build is unchanged within 0.3
  percent. On the benchmark inputs the lexer runs at 147 to 158 MB/s by default and 175 to 190 MB/s
  with `fast-lexer` on the build box (whitespace heavy: 152 to 233). `logos` with spans runs 2.5 to
  3.7 times faster than the `fast-lexer` build and `logos` copying text at about the same speed.

- **The compact scanner is half the instructions of the full one.** Tokenizing
  `elements_database.mdix` (release, callgrind): 19.25M instructions for `tokenize` (unchanged),
  9.11M for `tokenize_compact` (-52.6 percent). In wall-clock time (CI, two runners) it is 1.8 to 3.2 times
  the speed of `tokenize` on seven of the eight benchmark inputs and 1.1 to 1.3 times on `string_heavy`,
  where a third of the tokens still take the full scanner; `tokenize_compact().to_tokens()` is between
  0.7 and 1.2 times the speed of `tokenize`, so the gain reaches a caller that reads the compact stream.
- **Strings with escapes no longer fall back to the full scanner in the compact lexer.** On
  `string_heavy` (a third of its tokens) `tokenize_compact` goes from 4.83M to 2.27M instructions
  (-53 percent; release, callgrind, `fast-lexer`) and `tokenize_compact().to_tokens()` from 6.17M to
  4.68M (-24 percent); `tokenize` is unchanged (19.25M on `elements_database`). On `elements_database`
  `tokenize_compact` is 0.2 percent more instructions (9.08M to 9.10M): its tokens that still fall back
  pay one more call. On CI (Xeon 6973P-C) `string_heavy` went from 557 to 2,022 MB/s, 1.86 times
  `logos` spans (before: 0.42 to 0.52), and 1.25 times on a second runner (Xeon Platinum 8573C): the
  margin on this input, where a SIMD search meets logos' byte-at-a-time state machine, depends on the CPU.
- **Numbers with a suffix or an exponent, dates, timestamps and hex colors no longer fall back to the
  full scanner in the compact lexer.** `tokenize_compact` goes down by 10 to 17 percent in
  instructions on the generated inputs (`small_10kb` to `large_1mb`: 0.79M to 0.71M, 3.44M to 2.87M,
  30.2M to 25.1M) and by 2 percent on `elements_database` (381 scientific-notation tokens);
  `tokenize` is unchanged. On CI (Xeon Platinum 8573C) compact against `logos` spans went from 0.58,
  0.62 and 0.70 (another runner) to 0.79 on `small_10kb`, `medium_100kb` and `large_1mb`.
- **Block comments no longer fall back to the full scanner in the compact lexer** (backtick and `$`
  strings too, which no bench input has). `tokenize_compact` goes from 2.28M to 2.16M instructions
  on `comment_heavy` (-5.2 percent; release, callgrind, `fast-lexer`) and is 0.0 to 0.2 percent more
  on the inputs with none of these forms (the dispatch for a token the compact scanner refuses has
  three more arms: 4.5 instructions a call); `tokenize` is unchanged. Wall-clock was not measured
  for this step.
- **Hex and binary numbers, long and separated numbers, prefixed constructors and section headers no
  longer fall back to the full scanner in the compact lexer.** On the repo's 84 real `.mdix` files
  the tokens it stores as `Rich` go from 466 of 134,527 to 1, and none are left on the bench inputs
  (the section headers were all of them). `tokenize_compact` is 0.1 to 1.0 percent fewer
  instructions on seven bench inputs and 0.6 percent more on `string_heavy` (release, callgrind,
  `fast-lexer`); `tokenize` is unchanged. Raw content blocks stay on the full scanner. Wall-clock was
  not measured for this step.
- **`CompactTokens::to_tokens` is 11 to 19 percent faster.** Each arm of the conversion pushes its
  own token instead of building a `TokenType` that one shared push copies into the vector; that copy
  had made `to_tokens` 10 to 25 percent slower once hex, long and separated numbers, constructors and
  section headers went compact. Wall-clock (release, `fast-lexer`, one shared 1-vCPU machine, best
  median of three alternating runs): `to_tokens` takes 19.0, 132.8, 1,425, 688, 182 and 115
  microseconds on `small_10kb`, `medium_100kb`, `large_1mb`, `elements_database`, `string_heavy` and
  `quickfuncs_heavy`, against 22.1, 162.8, 1,752, 809, 205 and 135 before. The tokens are identical
  (the oracles and the lexer tests); `tokenize` and `tokenize_compact` are unchanged. On CI (runs 10 and 11
  of `lexer-throughput.yml`) compact plus `to_tokens` is 1.02 to 1.16 times the speed of the full scanner
  on three x64 CPUs (0.78 to 1.00 before) and 1.14 to 1.27 on arm64. Not measured by instruction count.
- **Hex and binary numbers are scanned and converted about twice as fast.** `scan_compact_radix` skips
  `i64::from_str_radix` for a run of at most 15 hex or 63 binary digits (it always fits), and
  `to_tokens` sums the digits in a checked loop instead of copying the span without its `_` and
  calling `from_str_radix`. On the generated `hex_heavy` input (release, `fast-lexer`, one shared
  1-vCPU machine, best median of three alternating runs) the compact scan takes 148 microseconds
  instead of 272 and `to_tokens` 150 instead of 298; callgrind: -22.6 percent instructions for
  `tokenize_compact`, -30.9 percent with `to_tokens`. The other inputs and the full scanner do not
  change (instruction counts within 0.02 percent), and neither do the five fixtures from the `msx`
  and `mid-engine` repositories, which have no `0x` or binary number. On CI (run 13, other CPUs than
  run 12) compact over the full scanner on `hex_heavy` went from 2.24, 2.66 and 2.75 to 3.16, 3.16 and
  3.22 (x64, arm64, macOS x64), compact plus `to_tokens` from 0.94, 1.22 and 1.06 to 1.46, 1.51 and 1.52.

- **The compact scan is 1 to 10 percent faster, the full scanner 2 to 9 percent, and no token behind a
  single space costs a call any more.** `skip_whitespace` is its two common answers (no whitespace, one
  space) as an `#[inline(always)]` front part, and the loop over longer whitespace is a never-inlined
  `skip_whitespace_run`, unchanged. Wall-clock (release, `fast-lexer`, one shared 1-vCPU machine, best
  median of three alternating runs): the compact scan of `msx_all`, a real file from the `msx`
  repository, 310.8 to 285.1 microseconds, `msx_aurora_emblem` 30.8 to 27.5, `msx_anim_motion_path`
  34.4 to 31.0; faster on all fourteen inputs. Instructions: compact `msx_all` -8.6 percent, full scanner
  -6.5 percent. The tokens are identical (the oracles and the lexer tests). On CI (run 14, against run 13,
  both with a Neoverse-V3 on the arm64 leg and `logos` at 1.000 of its earlier speed) the compact scan is
  13.5 percent faster, the full scanner 6.0 percent and compact plus `to_tokens` 4.1 percent.
- **Identifiers are scanned the way `logos` scans them: the compact scan is 7 to 14 percent faster.**
  The identifier arm took one byte at a time; `ident_run` takes eight with one bounds check and a
  chain of table tests that returns at the first byte that is not `[A-Za-z0-9_]`, the shape of
  `logos`' `_fast_loop!`. Wall-clock (release, `fast-lexer`, one shared 1-vCPU machine, best median of
  three alternating runs): the compact scan of `msx_all`, a real file from the `msx` repository, 284.6
  to 265.4 microseconds, `msx_aurora_emblem` 27.3 to 25.0, `msx_anim_motion_path` 30.8 to 27.6, the
  generated `elements_database` 619.8 to 534.0; faster on thirteen of fourteen inputs (6.7 to 13.9
  percent), the full scanner unchanged. Instructions: -13.0 percent on a file of identifiers, -8.7 on
  `elements_database`, -2.5 on `msx_all`. A word-at-a-time scan with arithmetic was slower and is not
  in. The tokens are identical (the oracles, the lexer tests and three new unit tests). On CI (run 15,
  against run 12 on the CPU models in both, with the radix and whitespace changes) the compact scan is
  22 percent faster on arm64 Neoverse-N2 and 20 percent on x64 EPYC 9V45 (median), `logos` flat.
### Fixed

- A function call missing its `)` at the end of `@DATA` no longer panics a debug build under
  `error_handling -> "continue"` or `"recover"`.

### Changed

- **The parser does less formatting and copying.** Sections parsed in order build straight into the
  document's arena instead of being copied into it, debug messages in the identifier analyzer are
  formatted only when they are written, and skipping blank tokens no longer builds a string for each
  one. Output is unchanged.
- **The loader keeps its `Document` to the end of the pipeline.** Stage 6 stores the enhanced
  `@QUICKFUNCS` section back into it, stage 7 resolves `@DATA` in it and merges the imported enums into
  its `@ENUMS` (`with_document_product`), and stages 8 and 9 (numeric-array homogenization and the
  `@SCHEMA` check of the resolved data) read its own arena instead of copying the resolved data into
  a scratch arena. `compile_to_resolved_ast` returns the export of that document; its result, errors
  and log lines are unchanged on all 84 corpus files and on the crafted sources. On the largest corpus
  file this step alone was 0.24 to 0.36 percent more instructions in a debug build; the next entry
  removes that and more (see Performance).
- **The loader builds no owned tree before its last stage.** The export of the parse result is gone:
  stage 5 is given an empty owned tree next to the document (the analyzer reads every section from
  the document), stage 6 enhances the document in place (`enhance_document`, crate private: no copy
  of an owned tree and no export of the section), and stage 7 resolves through the crate-private
  `ValueResolver::for_document`, which registers the local functions from the document's own
  enhanced `@QUICKFUNCS` section without copying them. The public constructors and `enhance` are
  unchanged. `ValueResolver::with_document_product` now reads no owned tree at all (it read the
  `@QUICKFUNCS` section of one): the owned tree passed to it is ignored, which narrows what the
  method does since the previous entry; nothing but the loader calls it.
- **Imported files stay in the arena.** The imports resolver keeps the `Document` it parses for each
  imported file as the file's only tree: it no longer exports an owned tree from it, attaches the
  config to that tree or lets the enhancer clone it. The nested imports and the seed namespaces are read
  from the document, the enhancer works in place, and only the enhanced `@QUICKFUNCS` section and the
  `@ENUMS` section are taken out of the document, because a namespace holds them as owned types.
  `resolve_imports` still takes caller-parsed owned trees. No signature changed.
- **`load_text` and the other loads no longer clone the resolved tree** before looking for a `@DLM`
  section: `determine_dlm_behavior` takes the tree by value and moves it into its result, and copies
  it only on the path that has to change a copy.
- **The comment at stage 8 of the loader is corrected.** A hand-written array of mixed numeric
  literals does not reach the homogenizer: semantic analysis rejects it, so only arrays a function
  computed are promoted.
- **Enum pre-resolution runs on the arena.** The first phase of value resolution, which checks every
  enum reference in `@DATA` and turns the ones inside expressions into integers, has one
  implementation over the arena (`ValueResolution/enum_resolution.rs`) in place of the owned walker of
  about 890 lines. The result, the errors and the log lines are unchanged. Data with no enum
  expression is no longer rebuilt, and a whole-pipeline instruction count is 0.3 to 4.4 percent
  lower on the five files measured. The loader now keeps its `Document` until stage 7 is done.
- **The data context and the call finder run on the arena.** The second and third phases of value
  resolution read the arena (`ValueResolution/data_context.rs` and `ast_walker.rs`) in place of the
  owned tree. The context, the calls found and every log line are unchanged. The alias pass no longer
  clones the whole data section, and the whole-pipeline instruction count is a further 0.2 to 0.7
  percent lower on the same five files.
- **The last two phases of value resolution run on the arena.** The write-back of results (phase 4,
  `ValueResolution/write_back.rs`) allocates each result and a copy of each array, object and
  constructor on the way to it, and shares the rest; the remaining identifiers (phase 5,
  `ValueResolution/identifier_resolution.rs`) are resolved the same way, with the path of an
  identifier built only when it resolves. With a document attached both read and rewrite the
  document's data, which holds the results afterwards; the owned data section is replaced by one
  export at the end, only when a phase changed the data or the owned tree had none. Results, errors,
  the history of calls and every log line are unchanged, quirks included (a node that shares a
  position with a call takes its result, a call whose position no node has is not written, a nested
  array that held a resolved identifier comes back as a plain array).
- **Language version 2.0.0.** `@CONFIG` `version -> "2.0.0"` is now a recognized
  language version. Before, the version manager accepted the string but treated the
  file as 1.0.0. 1.0.0 files still load. The two versions differ only in the DLM
  codecs: bzip2 and lzma are valid in 1.0.0 and invalid in 2.0.0, where the version
  check says they were removed. `VersionManager::is_compatible_with` now means "can
  read files up to that version", and `get_version_constraints` gains a
  `RemovedDLMModules` entry. The defaults (`OperationalSettings`, the config schema
  and the manager's fallback) stay at 1.0.0 for now.
- **Minimum supported Rust version is 1.75** (was 1.85). The crate and its tests build
  and pass on Rust 1.75.0. Four code changes made that possible: `std::sync::LazyLock`
  is replaced by a small `Lazy` type on `OnceLock`, two `Option::is_none_or` calls
  became `map_or(true, ..)`, one `Result::inspect_err` became `map_err`, and a
  temporary-lifetime pattern in `Runtime/format_options.rs` that only Rust 1.79 and
  later accepts was rewritten. The repository's `Cargo.lock` pins seven dependencies
  below their newest versions to stay inside 1.75.
- **Quickfunction execution and call discovery work on the arena.** Breaking for anyone who built a
  `FunctionInterpreter` or read a `FunctionCallInfo`: the interpreter's constructors no longer take the
  quickfunction list (`register_functions` does that work, once); `find_function` returns
  `Option<&DocQuickFunction>`; `LambdaAst` holds arena handles (`params: StrList`, `body: ExprId`,
  `statements: StmtList`) with its captured variables; `FunctionCallInfo.arguments` is an `ExprList`
  into the arena the call was found in, and `ASTWalker::find_all` returns the calls together with the
  scratch arena they point into. The language server's use of `ValueResolver::new` is unchanged. A
  script resolves exactly as before: the corpus, the crafted and the hand-built inputs give the same
  results, history and logs through every entry point.
- **A count in a binary file no longer sizes an allocation.** The `@CONFIG`, `@ENUMS`, `@DATA` and
  `@SECURITY` readers (the owned and the document paths) and the offset table of
  `BinaryUnpacker::unpack` and `unpack_document` reserved `Vec` capacity from the count they had
  just read, so a file with a valid checksum could claim up to 2,147,483,647 elements: the process
  aborted on the allocation (`memory allocation of 89730112656 bytes failed` for a packed file whose
  first enum name length was set to zero) and a negative count panicked with a capacity overflow. A
  negative count is now an error (`Invalid enum field count: -1 at Root`), and any other count
  reserves room for at most 1,024 elements before the first one is read; a count the data cannot
  back ends in a read error at the first missing element. Files that read before read the same
  (3,000 data entries and 2,500 enum fields are tested). On `elements_database.mdix` the debug
  instruction count of `unpack` plus `unpack_document` goes from a mean of 1,940.7M to 1,941.9M
  (+0.06 percent).
- **A length in a binary file no longer sizes an allocation.** The config, enums, data and security
  readers and the value decoder allocated a buffer of exactly the length they had just read for
  every name, path and object key, so a negative length panicked with a capacity overflow and a huge
  one asked for that many bytes. A negative length is now an error (`Invalid name length: -1 at
  Root`), and the bytes are read into a buffer that is reserved up front only to 4,096 bytes and
  grows with the data that is there; a length the data cannot back ends in the same `failed to fill
  whole buffer` read error as before, and no upper limit was added. Names of up to 70,000 bytes are
  tested. On `elements_database.mdix` the debug instruction count of `unpack` plus `unpack_document`
  goes from a mean of 1,940.7M before the counts change to 1,946.9M with both changes (+0.32 percent).
- **The header and the offset table of a binary file are validated on unpack.** `unpack` and
  `unpack_document` never called `BinaryHeader::validate`, so a wrong magic number, a version other
  than 1.0.0, a section count above 10 or an offset table inside the header was read as if it were
  fine, and an offset table entry with a negative offset or length (`-1`) panicked. They return an
  error now (`Invalid magic number: 0x4D444959`, `Invalid version: 2.0.0`, `Invalid section count:
  11`, `Invalid offset table position: 15`, `Offset entry 0 lies outside the data: offset -1, length
  40`). Every file the packer writes still unpacks.
- **`MdixMerger::merge_files` and `merge_files_weighted` no longer write the loader's log lines to
  stderr.** Results and error texts are unchanged; the warnings the loader only logs (for example
  `AST enhancement had N issue(s)`) are not shown during a merge any more.
- **`TokenType::Identifier`, `String`, `StringSingle`, `InterpolatedString` and `Comment` carry a
  `TokenText` instead of a `String`** (breaking, in the unreleased 2.0.0). Code that read the text
  through `str` methods, `==` or `{}` is unchanged; code that needs an owned `String` calls
  `.to_string()` or `.into_string()`, and a test that builds a token writes `"text".into()`.

- **`oracles/tok_gold.txt`: 92 lines corrected** (26 `fuzz/mut_*` files). The original lexer gives the
  same token streams as the current one on these files; the recorded lines were from other versions of
  them.

## [1.0.0] — 2026-07-21

### Added

- **Language & compiler pipeline** — full tokenize → parse → semantic
  analysis → AST enhancement → value resolution → array homogenization
  pipeline for the `.mdix` format: `@CONFIG`, `@IMPORTS` (local + cloud),
  `@ENUMS`, `@QUICKFUNCS` (compile-time expression evaluation), `@DATA`
  (flat properties, tables, group arrays, nested objects), `@SECURITY`.
- **Runtime data access** — `DixLoader` for loading from disk, string, or
  encrypted bytes; `DixData` for O(1) flattened dotted-path reads;
  `DixValue` covering every DixScript type.
- **Struct (de)serialization** — `DixSerialize`/`DixDeserialize` traits
  for converting between `DixData` and plain Rust structs without an
  intermediate hashmap.
- **Format conversion** — `DixConverter` for DixScript ⇄ JSON ⇄ TOML ⇄
  `HashMap<String, DixValue>`, in both directions.
- **DLM (Data Lifecycle Modules)** — compression (gzip/bzip2/lzma, all
  pure Rust) and encryption (AES-256-GCM, ChaCha20-Poly1305) applied at
  compile time via `@DLM(...)`, reversed at load time via `DixLoader`'s
  encrypted-load path. Keyfile and password (Argon2id-derived) modes.
- **Auditing** — `@DLM(DAuditor...)` DIY and Enhanced auditors, producing
  append-only `.mdix.au` compilation history alongside the compiled
  output. Native filesystem backend and browser `localStorage` backend
  (wasm32), selected automatically per target.
- **AST-level merge** — `MdixMerger` for merging multiple DixScript
  sources with weight-based (`WeightedPriority`, `PrimaryWins`,
  `SecondaryWins`) or strict (`ThrowOnConflict`) conflict resolution,
  configurable per-section and per-array-strategy.
- **Schema validation** — `SchemaBuilder`/`ValidationReport` for
  fluent, non-panicking runtime validation of a loaded `DixData` against
  an expected shape, collecting every violation rather than failing fast.
- **Querying** — `DixQuery`, LINQ-style chaining (`where_`, `order_by`,
  `select`, ...) over array fields and `GroupArray`s, plus
  wildcard-pattern queries across sibling paths.
- **Hot reload** — `HotReloadWatcher`, a poll-based file-change watcher
  for Rust consumers driving a game loop or tick.
- **Builder API** — `DixDataBuilder` and friends for constructing
  `DixData` (or writing a `.mdix` file directly) without a template file.
- **Source-text tooling** — `DixCompactor` for minifying/compacting
  `.mdix` source (token-based, not regex) and stripping comments.
- **Cross-platform** — builds on native (Linux/macOS/Windows/Android/iOS)
  and `wasm32-unknown-unknown`; every optional compression/encryption
  backend is pure Rust with no native C linking anywhere in the default
  feature set.
- **Error handling** — `ErrorManager` with per-instance isolated state,
  phase-classified errors (`DixError` over eleven compilation/runtime
  phases) with severity levels, plus `DiagnosticDumper` for standalone
  diagnostic reports.
