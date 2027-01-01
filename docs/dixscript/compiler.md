# dixscript: compiler

Lexer, parser, semantic analysis, version/feature gating, and the pipeline
entry point that drives them (`Runtime/loader.rs` — Runtime-layer, but
included here since it is the thing that actually calls tokenize, parse,
and analyze in sequence).

## Modules

### `Compiler/Core/Tokenizer/token.rs`

**What it does:** `SectionId` and `TokenType` — every token variant the
lexer can produce, including the section keywords (`@CONFIG`, `@DATA`,
etc.) and now `@RAW`.

**Decisions:**
- `TokenType::SectionRaw` and `TokenType::RawContent { tag, start, end }`
  were added following the exact existing pattern for every other section
  keyword: an enum variant, an `as_str`/`from_context_str` pair, and a
  `get_section_context` entry. `RawContent` is a new kind of token: instead
  of holding parsed text, it holds byte offsets into the tokenizer's own
  input, so the payload is never copied or UTF-8-validated at lex time.
- **Text is a `TokenText`, not a `String`.** `Identifier`, `String`,
  `StringSingle`, `InterpolatedString` and `Comment` carry a `TokenText`; the
  rare text variants (`HexColor`, `Date`, `Timestamp`, the three constructor
  tokens, `Error`) stay `String`. A `TokenText` derefs to `str`, compares with
  `str`, `&str` and `String`, and prints the same in `Debug`, so most code that
  read the `String` reads the `TokenText` unchanged; code that needs an owned
  `String` calls `.to_string()` (an inherent method) or `.into_string()`. This
  is a breaking change of a public enum, made in the unreleased 2.0.0.

### `Compiler/Core/Tokenizer/token_text.rs`

**What it does:** `TokenText`, the text a token carries: a read-only string that derefs to `str`.

**Decisions:**
- **Two layouts behind one feature.** By default a `TokenText` is a `String` inside: the same cost as
  before and no `unsafe`. With the `fast-lexer` feature, text of up to 22 bytes is stored inside the
  value (it is 24 bytes either way, the size of a `String`), and longer text on the heap as a
  `Box<str>`. 96 percent of the identifiers of the chemistry file are 22 bytes or shorter, so the lexer
  makes no allocation for them, a clone of a short token is a 24-byte copy, and dropping a stream of
  tokens frees nothing for them.
- **The `unsafe` is one block.** `TokenText::as_str` builds the `&str` of an inline value with
  `from_utf8_unchecked`. Its invariant is written above it: the only constructor of the inline
  variant copies the bytes of a `&str`, `len` is at most the capacity because that constructor
  chooses the layout by length, and nothing mutates either afterwards. A multi-byte character that
  straddles the capacity is never cut: the whole text goes to the heap.
- **Same observable behaviour as `String`.** `Debug` prints what a `String` prints (quotes and
  escapes), so the token dumps and the hashes of `tests/lexer_golden.rs` are the same under both
  layouts. `Hash`, `Ord` and `Eq` go through the text. `PartialEq` exists against `str`, `&str` and
  `String` in both directions.
- **Why a feature and not the default.** The crate has no other `unsafe` outside the SIMD whitespace
  finder, and `fast-lexer` adds a layout with a hand-checked invariant. It is off by default, CI runs
  the whole suite with and without it (`a-validate.yml`), and turning it on changes no output.
- **Tests.** Unit tests in the file: it behaves like the `String` it replaces on text of every
  length class (empty, short, exactly at the capacity, longer, multi-byte), orders and hashes like
  `str`, never calls different text equal, and under `fast-lexer` the layout switches at 22 and 23
  bytes and the value is 24 bytes.

### `Compiler/Core/Tokenizer/compact.rs`

**What it does:** The compact token stream: `RawToken` (a kind, a section, a byte span, a line and a
column: 20 bytes, `Copy`, no text), `RawKind`, and `CompactTokens`, which holds the stream and rebuilds
the tokens `tokenize` returns.

**Decisions:**
- **A span instead of text.** A rich `Token` is 72 bytes with `fast-lexer` on (measured with
  `size_of`) and carries an owned copy of its text, a parsed number, a line, a column and a section.
  A `RawToken` records what the token is and where: the text is cut from the source when someone asks
  (`CompactTokens::text_of`) and a number is parsed only in `to_tokens`. The lexer's job becomes
  finding the edges of tokens, which is what `logos` does too.
- **Plain forms only, one implementation of the rest.** `Tokenizer::scan_compact` scans the common
  plain forms: symbols, words (identifiers, keywords, `true`, `false`), integers of up to nine digits,
  plain decimals, strings (one with an escape is `scan_compact_escaped_string`'s; a newline before the
  closing quote makes it fall back), `//` comments, and operators of one to three characters. Three
  more scanners that only run for a token `scan_compact` refused take numbers with an `f` suffix or an
  exponent, dates and timestamps (`scan_compact_number_forms`, `scan_compact_date`) and hex colors
  (`scan_compact_hex_color`), and three more take block comments, backtick strings and `$` strings
  (`scan_compact_block_comment`, `scan_compact_raw_string`, `scan_compact_interpolated_string`).
  Three more take hex and binary numbers (`scan_compact_radix`), prefixed constructors
  (`scan_compact_constructor`) and section headers (`scan_compact_section`), and
  `scan_compact_number_forms` also takes long numbers and numbers with `_` separators. Everything
  else (a newline in a string, a number or a date of a shape those do not take, a block comment,
  backtick string or `$` string with no end, raw blocks, errors and their recovery) is
  `RawKind::Rich`: the same `scan_token` that `tokenize`
  runs scans it and the finished `Token` is kept in a side vector, so those forms have one
  implementation, not two. Modes that read the finished token pool (`debug_config.is_testing`) or gate
  tokens by language version run the full scanner and wrap its result.
- **`to_tokens` is `tokenize`.** `CompactTokens::to_tokens` returns exactly what `tokenize` returns on
  every input: the tokens with their line, column and section, the metadata and the lists. That is a
  tested property, not an intention (`tests/lexer_golden.rs`, `tests/lexer_compact.rs`,
  `tests/lexer_logos_parity.rs`), and it is what lets a consumer move to the compact stream one step at
  a time.
- **Each arm of `to_tokens` pushes its own token.** The match has one arm per kind. A single push
  after the match made every arm build a `TokenType` in a temporary and copy it into the vector, and
  once the rare kinds (hex, long and separated numbers, constructors, sections) had arms of their own
  that copy cost 10 to 25 percent of the conversion (measurements: the last Fixes entry in this
  file). `to_tokens` now defines a local macro, `emit!`, that does the push, and every arm calls it;
  the `Rich` arm pushes the stored token. The match is still exhaustive with no `_` arm, so a new
  `RawKind` is a compile error here. It is a macro and not a closure because a closure in this lexer
  compiled as a call. Moving the rare kinds into a `#[inline(never)]` function recovered about half
  of the loss and a wider hot set recovered none; only dropping the temporary did.
- **A hex or binary value is summed by a loop.** `radix_token` used to copy the span without its `_`
  and call `i64::from_str_radix`; on `hex_heavy` that call and the `_` search were about a sixth of
  the instructions of compact plus `to_tokens`. `parse_radix` sums the digits in a checked loop and
  gives what the call gave for every span the scanner can produce, and `None` (so 0, as before) for
  a byte that is not a digit of the radix, a value that does not fit and a span with no digit.
  `scan_compact_radix` does the same for its check that the digits fit an `i64`: a run of at most 15
  hex digits or 63 binary digits that does not start with `_` fits for sure and skips the call, and
  every other run gets the exact check as before.
- **A string with an escape is a span too.** `RawKind::StringEscaped` and `StringSingleEscaped` keep
  the raw text between the quotes, backslashes included (`text_of` returns it as it is). The text the
  string stands for is built when somebody asks: `CompactTokens::string_value` (borrowed for a plain
  string, built for one with an escape) and `to_tokens` do it with one routine, which cuts the source
  between two backslashes and runs the byte after each backslash through `escape_char`, the table the
  full scanner uses. The full scanner's quirks come with it and are pinned by tests: the byte after a
  backslash is cast to a `char`, so in `"\é"` the lead byte of `é` becomes `Ã` and its continuation
  byte starts the next piece, which is not valid UTF-8 and so is the empty string.
- **Numbers, dates and colors are spans too.** `RawKind::Float` (span: the number, the `f` or `F` is
  the byte after it and counts in the column), `ScientificNotation`, `Date`, `Timestamp` and
  `HexColor` (span: the `#` and its digits). `to_tokens` parses the span with the same `str::parse`
  the full scanner calls (`f32` for a float, `f64` for an exponent number) or copies it
  (`Date`, `Timestamp`, `HexColor` carry a `String`). Each scanner takes only the plain shape and
  returns `None` (the full scanner then runs) for anything where the full scanner's one loop goes on
  differently: an exponent with no digit, a `_` or a `-` after an exponent, a date after a `-`, a
  second `T`, a `.` with no digit before it, a zone without a colon, a `:`, a sign, a `T`, a `.` or a
  `Z` after a zone, a third dash. Bailing is always safe, taking too much is not.
- **Comments and strings with a delimiter are spans too.** A block comment is a `RawKind::Comment`,
  the kind `//` has (span: the text between `/*` and `*/`), and a backtick string a `RawKind::String`
  (span: the text between the backticks), so `to_tokens` needs nothing new for them. Both count line
  and column as `scan_multi_line_comment` and `scan_raw_string` do: the line grows by the newlines of
  the text, after a newline the column is measured from the last one, with none it grows by the text
  and the delimiters. The search for `*/` starts after the `/*`, so `/*/` does not end itself, and
  one with no end is the full scanner's, which reports it. A `$` string is
  `RawKind::InterpolatedString` and only where `is_advanced_section` says so (QuickFuncs, Imports,
  DLM); `CompactTokens::interpolated_text` builds its text the way `scan_interpolated_string` does:
  each byte is cast to a `char` (so `é` is the two `char`s `Ã©`, not one) and a backslash and the
  byte after it go through `escape_char`. Its end is the first quote outside braces (`{` opens a
  level, `}` closes one if there is one, an escaped byte is skipped); one with no closing quote is
  the full scanner's, which accepts it silently at the end of the input when the braces balance.
- **Radix and long numbers, constructors and section headers are spans too.** `RawKind::HexInteger`,
  `HexLong`, `BinaryInteger` and `BinaryLong` (span: the digits after `0x` or `0b`, `_` included, the
  `L` is the byte after it): `to_tokens` strips the `_` and gives an `Integer` when the value fits an
  `i32` and there is no suffix, a `Long` otherwise, as `scan_hex_literal` and `scan_binary_literal`
  do, and the scanner only takes a literal that parses (an empty one, or one past an `i64`, is the
  full scanner's error). `Long` (a decimal with an `L`, or too big for an `i32`), `IntegerWide` (an
  `Integer` written with `_` or with ten digits or more) and `DoubleSeparated`: a `_` is taken only
  between two digits, in the integer part or the fraction, where the full scanner takes it anywhere,
  and a `-` after the fraction goes on into a date there, so it is left to it. A constructor is the
  two bytes `t:`, `b:` or `r:` (the `(` is the next token) and the scanner pushes the same
  `PrefixedConstructorInfo` the full scanner does, because the metadata counts them. A section header
  is a `RawKind::Section` whose `section` is the section it opens (the token type comes from it,
  `section_token_type`), and the scanner moves `current_section` as for a stored token; the metadata
  lists the sections from a log the scanner keeps as it goes, because looking at every token for
  them cost 4.6 percent of `tokenize_compact` on `elements_database`. Raw content blocks stay
  `Rich`: one token a block, the payload is skipped by `memmem` in either scanner, they record
  ranges and have tag and error logic of their own, and the repo's `.mdix` files have none.
- **Quirks kept.** Columns count bytes, a `//` comment's text excludes the `//` and the newline is
  consumed with it (at the end of the input without a newline the column advances by 2 only), a text
  span that is not UTF-8 becomes the empty string on the bytes entry point. The tests pin all of them,
  because the compact scanner repeats the arithmetic for its own forms.
- **Line and column stay in the token.** 8 of the 20 bytes are the position. Leaving them out (a
  12-byte token, a table of newline offsets, positions found when asked) was measured on a stand-in
  scanner on two CI runners (see the Fixes entry and `benches/support/line_col_model.rs`) and nothing
  beat tracking in the loop: a table filled by the scan was 5 to 26 percent slower, a table built by a
  separate pass slower in 15 of 16 cells, a position for every token, which `to_tokens` needs, 36 to 77
  percent slower, and not tracking at all was not reliably faster. `lexer-throughput.yml` repeats the
  measurement (`line_column_study`).

### `Compiler/Core/Tokenizer/token_source.rs`

**What it does:** How the section parsers read tokens. `TokenSource` is implemented for `&[Token]` (the public parser constructors and the language server) and for `CompactSection`, a view of one section of the compact stream. `Cursor` is a parser's place in either.

**Decisions:**
- **Parsers are generic over the source, with `&[Token]` as the default type parameter**, so `DataSectionParser<'a>` and the other public names keep working, and each parser is compiled once per source.
- **A view, not a copy.** A `CompactSection` holds indices into the compact entries. The parentheses and end marker that `pack_section_tokens` adds are answered from stored positions. Kind, line and column come from the 20-byte entry; a word or number is read from the source only when a parser asks.
- **The kind is looked up once per token.** `Cursor` stores the current kind when it moves, because a recursive descent parser asks for it many times. The idea is LALRPOP's, which classifies each token into a terminal once and drives every decision from that. The rest of LALRPOP's runtime (an LR table and a symbol stack) was not adopted: recursive descent already keeps values on the call stack.
- **Unconverted parsers** (`@QUICKFUNCS` and `@DATA`) get `CompactSection::to_tokens`, which builds what the general parser built before.

### `Compiler/Core/Tokenizer/mod.rs`

**What it does:** Declares the tokenizer's modules and re-exports `Tokenizer`, `Token`, `TokenType`,
`TokenText` and the config-token splitter.

**Decisions:**
- `token_text` is a new module and `TokenText` is re-exported next to `TokenType`, so code that
  builds a token (tests, the language server) imports it from the same place.
- `compact` is a new module; `CompactTokens`, `RawKind` and `RawToken` are re-exported, so the benches
  and the tests name them from the same place as `Tokenizer`.

### `Compiler/Core/Tokenizer/lexer.rs`

**What it does:** Scans a source buffer into a `Vec<Token>`.

**Decisions:**
- `Tokenizer`'s input is `&[u8]`, not `&str`. This looks like a bigger
  change than it is: the scanning code already worked byte-wise
  internally (`self.input.as_bytes()` everywhere, and the `peek`/`advance`
  helpers already did a raw `byte as char` cast, not real UTF-8 decoding)
  and only the cutting of a text span ever did real UTF-8 validation (it was
  `TokenizerState::slice`, it is `Tokenizer::slice_at` now), and it still
  does on `&[u8]` input. `new`/
  `new_with_error_manager` stay as `&str`-taking wrappers over new
  `_from_bytes` cores, so none of the roughly twenty other call sites
  (benches, mdix-lsp, mdix-cli, the import resolver, the QuickFuncs
  section parser) needed to change.
- This is what makes `@RAW` able to hold real binary payloads: the bytes
  between a `content -> { ---tag--- … ---tag--- }` block's delimiters
  never pass through `str::from_utf8` at all. Every other token still
  does, with one change: a tokenizer built from `&str` knows its whole input is
  valid, so `slice_at` only checks that a span starts and ends on a char
  boundary (a span of valid text is valid exactly then, and a bad cut still
  gives the empty text it always gave).
- `scan_raw_content_block` finds the opening `---tag`, scans for the
  matching closing delimiter with `memchr::memmem::find` (same approach
  the existing multi-line-comment scanner already used), and requires an
  exact tag match — a stray `---something-else---` inside the payload is
  skipped rather than mistaken for the closer. Triggered only when the
  last two tokens pushed were `content` `->`, so `meta_data -> {` and
  `using -> {` in the same section are tokenized completely normally.

- **The speed pass.** The lexer output is unchanged token for token (see
  `tests/lexer_golden.rs`); only the cost changed.
  - `scan_token` starts with a first-byte dispatch (`START_CLASS`, a 256-entry table).
    Letters and `_` go straight to the identifier scan (or to a `b:(`, `t:(` or `r:(`
    constructor), `1` to `9` straight to the numeric scan, and ordinary punctuation straight to a
    `Symbol`. The bytes that some test of the old chain looks at (`/ @ " ' \` $ 0 - #`, the first
    byte of every operator, and `{`) still walk the chain in its old order. About half the tokens
    of a typical file are punctuation and a quarter are identifiers, and none of them used to skip
    the operator test.
  - The reserved words are `keyword_token`, a `match` on length and then text. The `phf` map it
    replaced hashed every identifier with SipHash-1-3.
  - `skip_whitespace` answers "no whitespace" and "one space" before any setup, and it is
    `#[inline(always)]` for exactly those two answers, so a token that follows a single space costs
    no call. Everything else is `skip_whitespace_run` (never inlined): runs of up to 16 bytes with a
    plain loop, and only longer runs take the SSE2/NEON path and a `memchr` count.
  - Identifier, numeric and hex color scans keep the position in a local and write line and column
    once (none of their bytes is a newline). A number is parsed in place from the source slice; it
    is copied only to strip underscores or to become the text of a date or timestamp.
  - A plain decimal (`[-]digits.digits`, at most 2^53 as an integer, at most 19 digits) is
    computed as one correctly rounded division (`parse_plain_decimal`), which is the result
    `str::parse::<f64>` reaches by a longer route; anything else still uses `str::parse`.
  - `update_section_context` and the section list of the metadata look at nine token types
    instead of calling `get_section_context` and comparing strings for every token.
  - The token vector is sized for about one token per 6 bytes (one per 7 is typical), which avoids
    the regrow and copy that a one-per-10 estimate paid on a large file.
  - Token text is a `TokenText` (see `token_text.rs`). A string literal without escapes is copied once,
    from the source into the token, with no intermediate `String`; only a string with escapes builds
    one. With the `fast-lexer` feature the lexer makes no allocation for text of up to 22 bytes. A
    bound experiment (identifiers given empty text) had put the most that removing the identifier
    allocations could save at 5.9M of 23.9M instructions; the measured saving is in the entry
    "Fixes and Problems: the lexer allocates less, and is compared with logos".

**Benchmarks:** see `benches/raw_section_benchmark.rs` for content-scan
throughput across payload sizes.

**Tests:** `tests/raw_section_tests.rs` covers section-keyword
recognition, correct byte-range extraction, mismatched open/close tags,
an unterminated block, and a payload containing an unrelated `---`
sequence that must not be mistaken for the closer.
- **The compact scanner** (`tokenize_compact`, `scan_compact`, `scan_compact_number`): a second loop
  over the same state that records a kind and a span instead of building a `Token`, for the plain
  forms only; see `compact.rs`. It shares `skip_whitespace`, the operator tables and the keyword
  list's answers with the full scanner, and sends everything else to `scan_token` through
  `scan_token_fallback`. A `0` starts a decimal like `1` to `9`; `0x` and `0b` come back to the full
  scanner because a letter after the digits continues a number (`NUMBER_CONTINUES`). `{` is a symbol
  except right after `content ->` in a raw section. `keyword_kind` answers on bytes what
  `keyword_token` answers on a `&str`, and a unit test pins the two together on every keyword, every
  one-byte edit of each and every word of up to three bytes over a keyword alphabet.
- **The compact loop holds only the compact path.** What `scan_compact` refuses goes to
  `compact_slow_path`, a never-inlined method: a string with an escape (`scan_compact_escaped_string`),
  a number, a date or a timestamp of the shapes above, a hex or binary number, a hex color, a block
  comment, a backtick string, a `$` string, a prefixed constructor, a section header, otherwise
  `scan_token_fallback` with the full scanner's error handling and recovery. Handling escapes
  inside `scan_compact`, or calling the helper from the loop, made the compact scanner 2.8 to 4.5
  percent more instructions on `elements_database`, which has no escaped string: the loop's register
  use changed (see the Fixes entry "strings with escapes in the compact lexer"). `escape_char` is the
  one escape table; `process_escape_sequence` calls it.
- **Helpers that two scanners share are `#[inline(always)]` when the full scanner's loop uses
  them.** `try_scan_section_keyword` got a second caller (`scan_compact_section`) and without the
  attribute the compiler stopped inlining it into `scan_token`: `tokenize` went up by 91,823
  instructions on `elements_database` (0.5 percent), a call in its loop. A closure for a digit run in
  `scan_compact_number_forms` was compiled as a call of its own (592,576 instructions on
  `large_1mb`, +2.5 percent of `tokenize_compact`): `digit_run` and `digits_from` are
  `#[inline(always)]` functions, which a closure cannot be on stable. `parse_plain_decimal` is the
  same kind of case: a second caller (the `DoubleSeparated` arm of `to_tokens`) moved `tokenize` up
  by 1.2 to 3.8 percent, so that arm reads the number with `str::parse` through `number`, which
  gives the same `f64` by `parse_plain_decimal`'s own contract.
- **`scan_token` stays inlined into `tokenize`.** With two callers the compiler stopped inlining it
  and the full scanner got 9 percent slower (21.08M instructions against 19.28M). `scan_token` is
  `#[inline(always)]` and the compact scanner calls it through a never-inlined
  `scan_token_fallback`, which brings the full scanner back to 19.25M.
- **One table for operators.** `operator_type2` and `operator_type3` serve both scanners. The full
  scanner passes `current as u8`; its characters are bytes cast to `char` (see above), so nothing is
  truncated.
- **`skip_whitespace` is split in two: the common answers inline, the loop not.** The compact loop
  calls it for almost every token (about 33,800 calls for the 32,447 tokens of `msx_all`), and 16 or so
  instructions of each call were the call itself and the two early answers. The front part is
  `#[inline(always)]` at its seven callers (the compact loop and the full scanner's), the run handler
  is `#[inline(never)]`. See the last Fixes entry for the numbers, and for the two ways of speeding up
  the run itself that did not pay. The full scanner got faster too (-6.5 and -7.2 percent
  instructions on `msx_all` and `elements_database`), so the inlining list above is not disturbed.
- **An identifier is scanned the way `logos` scans one.** The identifier arm of `scan_compact` used
  to loop a byte at a time over `IDENT_CONT` (a bounds check and two tests per byte). `ident_run`
  takes the run eight bytes at a time: one bounds check for the chunk, then a chain of table tests
  that returns at the first byte that is not `[A-Za-z0-9_]`, the shape of `logos`' `_fast_loop!`
  (which does it 16 at a time). The rule that a `-` before a letter or `_` continues a word, outside
  an expression, stays outside it, in the arm. A word-at-a-time scan with arithmetic (SWAR) was tried
  first and lost: see the last Fixes entry. Three unit tests in `lexer.rs` (`ident_run_tests`) check
  it against the table loop for every byte value at every place of a chunk and every run length.

### `Compiler/Core/Tokenizer/config_token_splitter.rs`

**What it does:** Splits a full DixScript token stream at the `@CONFIG` section boundary.

**Decisions:**
- `split_config_tokens` moves the tokens into the two result vectors (`split_off`) instead of copying them with `to_vec`. Every identifier, string and comment token owns a `String`, so the copy cost one allocation for each of them. The result is the same token for token; `tests/config_token_split.rs` checks it against the cloning algorithm.

`split_config_compact` is the same split over compact tokens: it finds the `@CONFIG` entries by their shape and builds only those.

### `Compiler/AST/raw.rs`

**What it does:** `RawBlock`, `RawField`, `RawContent` — the AST shape for
one `@RAW(...)` occurrence.

**Decisions:**
- `DixScript.raw` is `Vec<RawBlock>`, not `Option<RawSection>`. Every
  other section either exists once or (`@DATA`/`@QUICKFUNCS`/`@ENUMS`)
  merges multiple textual blocks into one logical collection. `@RAW`
  blocks do not merge — each one is independently identified and
  complete — so multiple `@RAW(...)` occurrences in a file are just
  multiple `RawBlock`s, not fragments of something shared.
- `content` is `Option<RawContent>`, not required, even though a real
  block always needs one. The parser stays permissive and builds the
  best AST it can; `raw_section_analyzer.rs` is where "missing content"
  becomes an actual error.

### `Compiler/Core/SectionParsers/raw_section_parser.rs`

**What it does:** Parses one `@RAW(...)` occurrence's tokens into a `RawBlock`.

**Decisions:**
- `parse_section_doc` is the real parse and returns the `DocRawBlock` section with its nodes left in the
  parser's own arena, and `into_arena` returns that arena. `parse_section` is a wrapper that exports,
  so existing callers are unchanged, and `general_parser.rs` uses the first two to merge the arenas.
- Structure mirrors `security_section_parser.rs` closely (same recovery helpers, same field-list
  parsing for `meta_data` and `using`). `content`'s right-hand side is different from every other
  section value: it is never `{` or `}` tokens at the parser level, because the lexer already
  consumed the whole delimited block into one `RawContent` token. Parsing `content -> ...` is just
  "consume the arrow, consume exactly one `RawContent` token".
- Unlike `@SECURITY`, `meta_data`, `using` and `content` are the only three recognized block
  names. An unrecognized key is a parse error here rather than silently accepted.
- This is the second parser built on the arena AST. The parser owns an `Arena`, builds every field
  value as a node there, keeps the fields as `DocRawField` records that hold the value ids, and
  exports the finished block once, at the end of `parse_section`, through `DocRawBlock::export`.
  The `content` token is a plain `RawContent` that the arena does not touch. The public interface
  and the result are unchanged.
- As in the `@SECURITY` parser, it exports at the end of the section because sections are parsed in
  parallel, and `parse_raw_value` reads the current token through a copy of the shared slice so the
  arena can be borrowed mutably while the token is read. The end-of-file token is a module-level
  `static` shared by `current()` and `parse_raw_value`.
- The public items now carry doc comments, and the module documentation describes the arena.

**Tests:** `tests/raw_parser_tests.rs` pins the parser itself (positions, error strategies and
diagnostics). `tests/raw_section_tests.rs` has multiple distinct blocks and the feature-gating
tests (`raw_section_allowed_by_default_advanced_mode`, `raw_section_allowed_with_explicit_feature`,
`raw_section_rejected_without_feature_enabled`), which exercise this parser through the full
`DixLoader` pipeline.

### `Compiler/Core/SectionAnalyzers/raw_section_analyzer.rs`

**What it does:** Semantic validation across every `@RAW` block in a file.

**Decisions:**
- Takes every block at once, not a single section: the cross-block checks
  (unique `meta_data.id`, unique delimiter tag) need every block visible
  at once, which no single block has on its own. Per-block checks
  (required `id`/`format`/`content`, type-checking `size`/`checksum` when
  present) run first; cross-block uniqueness runs second, using an
  `FxHashMap` keyed by id/tag. The map borrows its keys from the arena and
  from the block, so the check allocates no strings.
- **One implementation, two entry points.** `analyze_doc(&[DocRawBlock],
  &Arena, ...)` holds the checks and reads values through the arena.
  `analyze(&[RawBlock], ...)` stays for callers that only have an owned
  `DixScript`: it copies the blocks into a scratch arena and calls
  `analyze_doc`, so the two cannot disagree. `GeneralSemanticAnalyzer` calls
  `analyze_doc` when it was given a `Document` and `analyze` when it was not.
- `using` is deliberately not validated against a fixed key set — a
  `module`-specific decoder legitimately needs different hint keys, so
  only the well-known ones (`filter`/`compression`/`threads`/`module`)
  get a type check when present.

**Tests:** `tests/raw_section_tests.rs` (through the loader) and
`tests/raw_analyzer_document.rs` (the diagnostics themselves, on both paths).

**Benchmarks:** `benches/raw_section_benchmark.rs`'s
`raw_section_full_pipeline` group tracks how the uniqueness check scales
with block count (10 / 100 / 1,000 blocks in one file).

**Tests:** `tests/raw_section_tests.rs` — duplicate id, duplicate tag,
missing id/format/content, wrong type for `size`.

### `Builtins/Static/schema_object.rs`

**What it does:** The `Schema` builtin static object — one method per field
type (`Schema.Int`, `Schema.String`, `Schema.Bool`, `Schema.Enum`, ...), each
returning a canonical descriptor Object (`type` / `required` / whichever
constraint keys were supplied).

**Decisions:**
- Method names are **capitalised**. The lowercase spellings (`int`,
  `string`, `bool`, `enum`, ...) are all lexer keywords, and
  `identifier_pattern_analyzer.rs` only accepts a plain `Identifier` after
  `.`, so `Schema.int(...)` could never be written in source. The
  descriptor's own `"type"` value stays lowercase — that is the DataType
  name, not a method name.
- A constraint that wasn't supplied is omitted from the Object entirely
  rather than stored as null, so `.get(key)` cleanly means "no constraint".
- The builtin is the single source of truth for which methods exist and
  which arguments each accepts; the analyzer calls it rather than
  re-implementing argument rules.

### `Builtins/Static/dix_object.rs`

**What it does:** Dix static object - Core DixScript utilities.

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `Compiler/AST/schema.rs`

**What it does:** `SchemaBlock` and `SchemaField` — the AST shape for
`@SCHEMA(...)`.

**Decisions:**
- `DixScript.schema` is `Option<SchemaBlock>` — a singleton like
  `@SECURITY`, not a `Vec` like `@RAW`: one schema describes one file's one
  `@DATA` section, so there is nothing to keep independent.
- A `SchemaField` stores the descriptor **as written** (`method` + literal
  `arguments`), not an evaluated result. Evaluation is the analyzer's job,
  by calling the `Schema` builtin. Same parse/semantic split every other
  section uses.
- `path` is the same `TablePath` `@DATA` uses for dotted addressing.

### `Compiler/Core/SectionParsers/schema_section_parser.rs`

**What it does:** Parses one `@SCHEMA(...)` into a `SchemaBlock`. Grammar:
`path = Schema.<Type>(literal, ...)`, commas between fields optional.

**Decisions:**
- `parse_section_doc` is the real parse and returns the `DocSchema` section with its nodes left in the
  parser's own arena, and `into_arena` returns that arena. `parse_section` is a wrapper that exports,
  so existing callers are unchanged, and `general_parser.rs` uses the first two to merge the arenas.
- Its own mini-parser rather than wrapping `DataSectionParser`. The original plan was to reuse
  `@DATA`'s value grammar, but `@DATA`'s parser has no static-builtin-call arm
  (`IdentifierPatternType::StaticMethodCall` is only handled inside QuickFuncs), so it cannot parse
  `Schema.Int(...)`. The descriptor is narrow enough, a fixed call with literal arguments, that no
  expression grammar is needed.
- A lowercase type name is caught and reported with the capitalised spelling as a hint, since it is
  the one mistake people will make.
- `first_error()` exists so `GeneralParser` can fail loudly. A section parser returning `None`
  becomes an **absent section**, not a compile error. That is harmless for most sections, but an
  absent `@SCHEMA` means *no validation at all*, so a typo would silently switch checking off for
  the whole file. Under Halt, `GeneralParser` now turns a malformed `@SCHEMA` into an error
  instead.
- This is the third parser built on the arena AST. The parser owns an `Arena`, builds every literal
  argument as a node there, keeps each field as a `DocSchemaField` record whose arguments are a run
  of value ids, and exports the finished section once, at the end of `parse_section`, through
  `DocSchema::export`. The arguments of one call are collected in a scratch `Vec<ValueId>` and
  stored once with `Arena::alloc_value_list`, because their count is unknown until the closing
  parenthesis. A call that fails part way leaves its nodes unreferenced in the arena, which is
  harmless because the arena is append-only and is dropped with the parser. The public interface,
  including `first_error()`, and the result are unchanged.
- As in the other converted parsers, it exports at the end of the section, `parse_argument` reads
  the current token through a copy of the shared slice, and the end-of-file token is a module-level
  `static` shared by `current()` and `parse_argument`.
- The public items now carry doc comments, and the module documentation describes the arena.

**Tests:** `tests/schema_parser_tests.rs` pins the parser itself (positions, literal kinds, error
strategies and the halt message). `tests/schema_section_tests.rs` has flat and dotted paths,
optional commas, keyword-named path segments, negative bounds, lowercase type name, malformed
section and non-literal argument, through the loader.

### `Compiler/AST/Visitors/type_inference_visitor.rs`

**What it does:** Infers the type of a value or an expression from the symbol table and from the
types of the local variables it was given: literals, function and method calls, arithmetic,
qualified identifiers (enum access, namespaced calls, methods on typed collections), index and
property access. The `@DATA` analyzer, the `@QUICKFUNCS` analyzer and the language server use it.

**Decisions:**
- **The four owned entry points are wrappers.** `infer_type_from_value`, `infer_type_from_expression`,
  `infer_element_type_from_value` and `infer_element_type_from_expression` copy their argument into a
  scratch arena and call the entry point of the same name with an `_id` suffix, which lives in
  `type_inference_arena.rs` (see `arena-ast.md`). There is one implementation of the walk, so the two
  forms cannot disagree. A caller that already holds an arena should call the `_id` forms: they copy
  nothing.
- **What depends on names alone stays here and is shared:** the method tables, the identifier and
  function lookups, the function return types, the numeric check and the tuple slot of a positional
  method. The tree-walking code that used to be here (about 750 lines) and the two method tables only it
  used are gone.
- **The cost for the language server is not measured.** It calls the owned entry points on single
  expressions, so each call now copies that expression's subtree into an arena first. That is linear in
  the size of the expression, and the expressions it asks about are small, but a very deep expression
  asked about at every level of its own walk would pay for the copy at each level.
- The public items of this file now have rustdoc, with two examples that run as doctests.
- `tests/type_inference_arena.rs` pins the answers to the ones the owned walker gave before it was
  removed.

### `Compiler/Core/SectionAnalyzers/data_section_analyzer.rs`

**What it does:** Checks the `@DATA` section: the two-tier ordering (flat properties before tables
and group arrays), unique table paths, group array paths, flat names and table property names,
reserved keywords, declared against inferred types (with the int to long and int to float
widenings), array homogeneity, nesting depth (12 levels), object literal duplicates, tuples (6
elements), blob and regex constructors, enum values and function calls. It builds the two indexes
the later stages use (short name to full paths, and path to type) and registers every property in
the symbol table.

**Decisions:**
- **One implementation, two entry points.** `analyze_doc(&DocData, &Arena, ...)` holds the checks
  and reads values through the arena. `analyze(&DataSection, ...)` stays for callers that only have
  an owned `DixScript`: it copies the section into a scratch arena and calls `analyze_doc`, so the
  two cannot disagree.
- **Types are inferred with the arena entry points of `TypeInferenceVisitor`,** at every nesting
  level as before. Exporting each value to the owned type to call the owned visitor would copy every
  subtree at every level, which would make the largest section slower than it was.
- The arena is passed down through the validators as an argument. Storing a reference to it in the
  analyzer would add a second lifetime to a type that is built in several places.
- The checks and the order they run in are unchanged, so the diagnostics, their positions, the
  indexes and the symbol table entries are the same. The exemption that lets two objects sit
  together in an array is redundant (two objects already compare equal) and was left as it was.
- Some branches cannot be reached from text, because the parser merges or drops the input first: a
  flat property after a table, an expression value, a blob or regex with no or a non-string
  argument, a nested array value. Tests build those sections by hand.

**Tests:** `tests/data_parser_tests.rs` (the parser) and `tests/data_analyzer_document.rs` (the
diagnostics, indexes and symbol table entries, on both paths).

### `Compiler/Core/SectionAnalyzers/security_section_analyzer.rs`

**What it does:** Checks the `@SECURITY` section and reports what will fall back to a default: an
empty section, an unknown or empty block, a missing or mistyped `mode`, `algorithm` or `kdf`, a weak
algorithm (`xor`), key derivation parameters below their recommended minimum, a keystore
`backup_count` outside 0 to 10, and a manual mode whose plaintext key warning was not accepted.

**Decisions:**
- **It only warns.** Every fallback is applied when the file is encrypted, so none of these stops a
  compile and `result.errors` stays empty. Warning ids are `SEC_WARN001` to `SEC_WARN008`. The rule
  that `@DLM` with an encryptor needs a `@SECURITY` section (`SEM0002`) belongs to the orchestrator,
  not to this analyzer.
- **One implementation, two entry points.** `analyze_doc(&DocSecurity, &Arena, ...)` holds the checks
  and reads values through the arena. `analyze(&SecuritySection, ...)` stays for callers that only
  have an owned `DixScript`: it copies the section into a scratch arena and calls `analyze_doc`, so
  the two cannot disagree.
- **A repeated key or block resolves in two different ways, and both are kept.** In the encryption
  config, the keystore block and the validation block the last field with a key wins. The manual mode
  check takes the first `manual_key_warning_accepted`. Of two blocks with the same name the last one
  wins. These look inconsistent, but they are what the analyzer always did, so tests pin each one.
- Block names and the `kdf` and checksum algorithm names are matched ignoring ASCII case. The `mode`
  and `algorithm` names are matched exactly.
- Key derivation parameters must be integers. A value written as a long, such as `100L`, is not
  compared against the minimum and is ignored.

**Tests:** `tests/security_section_tests.rs` (the parser) and `tests/security_analyzer_document.rs`
(the diagnostics themselves, on both paths).

### `Compiler/Core/SectionAnalyzers/schema_section_analyzer.rs`

**What it does:** Validates `@SCHEMA` descriptors, then checks `@DATA`
against them: presence, type, numeric `min`/`max`, string
`minLength`/`maxLength`, array `minItems`/`maxItems`, enum name.

**Decisions:**
- Runs **twice**. From the semantic phase (`analyze_phase7b_schema`) against
  the `@DATA` AST as parsed — plain literals are fully checked, so
  `mdix validate` and the LSP see real schema errors, while values not
  knowable yet (QuickFunc calls, references, expressions) classify as
  deferred and are skipped rather than failed. Then from `DixLoader`
  (Stage 9) against the resolved AST, where computed values are concrete —
  the only place a schema can constrain a QuickFunc-produced value.
- Numeric compatibility widens, never narrows: `Int` takes an integer,
  `Long` an integer or long, `Float`/`Double` any numeric. A bare `1.5` is
  a double, so rejecting it for `Schema.Float` would force an `f` suffix on
  every value for no benefit.
- An explicit `<type>` annotation on the `@DATA` property takes precedence
  over the literal's own kind, since it is what the runtime stores.
- `is_success` is derived from the error list in a wrapper around the
  checks, not at the end of them — the Halt strategy returns early from
  inside the checks, and `SectionAnalysisResult::new` defaults it to false.
- Error ids `SCH001`–`SCH007`; warning `SCHEMA_WARN001` (empty schema).
- **One implementation, four entry points.** `analyze_doc(&DocSchema, Option<&DocData>, &Arena, ...)`
  holds the checks and reads both sections through the arena, and `validate_resolved_doc` (crate
  private) runs the same checks for the loader. `analyze` and `validate_resolved` keep their owned
  signatures and copy the schema and the data into a scratch arena before calling them, so the four
  cannot disagree.
- **The post-resolution pass reads the document.** `DixLoader` calls `validate_resolved_doc` with the
  schema, the data and the arena of the document that value resolution resolved in place, so Stage 9
  copies nothing. `validate_resolved` stays for callers that hold the sections as owned types and
  still pays one copy of the resolved `@DATA` section; nothing in the library calls it any more.
- The `Schema` builtin takes owned values, so `build_descriptor` copies the arguments of each field
  out of the arena before calling it. They are a handful of literals, not the data section.
- A string's length is its number of characters, not its bytes, so `"héllo wörld"` is 11.

**Not done:** no nested-object shape validation (`Schema.Object` checks
presence and kind only), no wildcard paths, no runtime validation of data
supplied after compilation — compile-time only.

**Tests:** `tests/schema_section_tests.rs` — missing/optional fields, wrong
type, numeric/string/array bounds, table and group-array paths, enums, the
post-resolution stage, feature gating. `tests/schema_analyzer_document.rs`
pins the diagnostics themselves and compares the three entry points. `tests/loader_document.rs`
compares the diagnostics of the loader's stage 9 (`validate_resolved_doc`) with `validate_resolved`
on a schema that a computed value satisfies and on one it violates.

### `Runtime/loader.rs`

**What it does:** Runtime-layer, but the actual pipeline entry point —
reads a file (or takes source text directly), then drives tokenize,
parse, semantic analysis, enhancement, value resolution, homogenization and schema
validation in sequence, and returns the arena `Document` (`compile_to_document`) or its export
(`compile_to_resolved_ast`).

**Decisions:**
- **The pipeline takes bytes.** `compile_document_from_bytes` takes `&[u8]`. The two file-reading
  paths (`load_text`, `compile_to_resolved_ast`) call `fs::read` instead of `fs::read_to_string` and
  hand the bytes over directly, which a file with a genuinely binary `@RAW` payload needs in order to
  load at all; a caller with text in memory passes `str::as_bytes()`. A `compile_source` wrapper
  that took `&str`, and `compile_source_from_bytes`, which was the pipeline followed by an export,
  existed until `load_text` and `load_from_str` stopped exporting; both were removed (see the entry
  on `DixData` at the end).
- **The pipeline's product is the arena `Document`.** `compile_document_from_bytes` runs the nine
  stages and returns the `Document`; `compile_to_document` and `compile_to_document_from_str` are
  its public entry points. `compile_to_resolved_ast` and `compile_to_resolved_ast_from_str` are the
  document entry points followed by one `export`, so each owned entry point has one implementation and cannot disagree
  with the document one. The two path entry points share `document_from_path` and the two string
  entry points share `document_from_str`; each is told the public method's name, so the first log
  line of an owned entry point is the one it always was.
- **What the document holds when it is returned.** The enhanced `@QUICKFUNCS` section (the enhancer
  stores it back), the resolved `@DATA` with its numeric arrays homogenized, the `@ENUMS` section
  with the imported enums the data referenced merged in, and every other section as it parsed. Its
  export is what `compile_to_resolved_ast` returned before the document became the product.
- **Stage 8 and stage 9 read the document's own arena.** Stage 8 is `homogenize_document` and stage 9
  is `SchemaSectionAnalyzer::validate_resolved_doc`, so neither copies the resolved `@DATA` section
  into a scratch arena. Stage 9 uses the resolved data to check a schema against values a QuickFunc
  computed; a file whose plain literals already failed never reaches it, so nothing is reported
  twice.
- **Stage 8 only finds arrays a function computed.** Semantic analysis rejects a literal array of
  mixed numeric types (`Array in property 'x' contains mixed types: Int and Double`), so for text
  parsed from a source the homogenizer never sees one. The comment at stage 8 said a hand-written
  `[12.3, 4, 4.9]` gets the same treatment; it does not, and the comment is corrected.
  `m09_mixed_literal_array` in `tests/loader_document.rs` pins the rejection.
- **No owned tree between the parse and the end.** Stage 4 calls `GeneralParser::parse_document` and
  the `Document` it returns is the only tree stages 5 to 9 work on; nothing is exported until a
  caller of an owned entry point exports the result. Stage 5 (`with_document`) is given an empty
  `DixScript` next to the document: the analyzer's constructors take an owned tree for the callers
  that have no document, and with one attached every section is read from the document (the
  analyzer's own section says how that is checked). Stage 6 is `enhance_document`, which enhances the
  document's `@QUICKFUNCS` in place, stores the section back, and neither copies an owned tree nor
  exports the section. Stage 7 is `ValueResolver::for_document`: the phases rewrite `@DATA` in the
  document's arena, the imported enums are merged into its `@ENUMS`, the local functions are the
  document's own enhanced section, and no owned tree exists to be exported, copied or dropped. The
  conditions that decide whether stage 7 runs read the document. Imported files
  are parsed into a `Document` by the imports resolver, which analyzes and enhances it in place
  and exports only the functions section its namespace needs.
- **`determine_dlm_behavior` takes the tree by value.** It used to clone the whole resolved tree into
  its result before it looked for a `@DLM` section, on the `load_text` path, whether or not the file
  had one. It moves the tree into the result, which is what a file with no modules returns, and
  copies it only on the path that has to change a copy (a compressor or an encryptor). Both feature
  variants of the function changed.
- **`compile_with_dlm_from_str` packs the `Document`.** It compiles to the document, gives the
  document its security section (the small section is exported, passed to
  `ensure_valid_security_section` and imported back; nothing else is copied) and calls
  `pack_document`, and a source with a compressor or an encryptor then goes to
  `DLMPipelineExecutor::execute_document`, so the document is never exported. Before this it
  exported, cloned the whole tree to set the security section on the clone, and packed the clone.
- **`load_text` and `load_from_str` build their `DixData` from the document.** `DixData::from_document`
  reads it, so neither exports an owned tree. `determine_dlm_behavior` takes the document and returns
  it in `DLMFileGeneration.resolved`. A file with no DLM modules returns it as it is; a file with only
  an auditor audits it with `EnhancedAuditor::new_document`; a file with a compressor or an encryptor
  works on a clone of the document (the default security section, `pack_document`,
  `execute_document`), so the document that is returned keeps the security section the compile gave
  it, as the exported tree used to. The two decompile paths still unpack to an owned tree and call
  `from_ast`: `unpack_document` and `from_document` were measured there and the count did not drop
  beyond run-to-run noise.

Tokens come from `tokenize_compact`. Full tokens are built per section and the compact ones dropped before parsing.

### `Runtime/compactor.rs`

Rebuilds source text from tokens. It needs every token, so it uses `tokenize_compact().to_tokens()`.

### `Runtime/key_resolver.rs`

**What it does:** Resolves encryption keys for DLM modules at load time.

**Decisions:**
- The private `log_debug` is replaced by `log_debug_with`, which hands the closure to the manager. Nothing else called `log_debug`.

### `Compiler/Core/general_parser.rs`

**What it does:** Top-level section dispatch: extracts each section's
token stream, parses it, and assigns the result onto a `Document`, which `parse` exports as the
`DixScript` AST.

**Decisions:**
- **`parse_document` is the real parse, and `parse` is a wrapper.** `parse_document` returns a
  `Document`: one arena plus the sections. Sections parsed one after another build straight into the
  document's arena. Sections parsed in parallel each build into an arena of their own, and those are
  appended to the document's arena in source order, after the parallel part, whichever thread
  finished first. Either way the result is the same on every run. `parse` is `parse_document` followed by one `export`, so every existing
  caller is unchanged. The stages that move to the arena call `parse_document` and read the
  `Document`.
- `@SECURITY` is the one section that is sometimes created by the parser: a file with an encryptor
  module gets a section completed by `SecurityUtilities`, which works on the owned type. That file's
  section is exported, completed and imported again into the document's arena.
- `assign_section_to_document` needed a third assignment mode for `@RAW`,
  alongside the existing two: overwrite (singleton sections) and merge
  (`@DATA`/`@QUICKFUNCS`/`@ENUMS`, which combine same-name blocks into one
  collection). `@RAW` appends — `ParsedSection::Raw(Some((block, arena)))` appends
  the arena and pushes the shifted block onto `document.raw` rather than replacing anything, so multiple `@RAW`
  blocks in one file each land correctly instead of the last one
  overwriting the others.
- `has_raw_enabled` follows the same `operational_settings.is_feature_enabled("raw")`
  pattern as every other gated section.
- `@SCHEMA` is a singleton, so `ParsedSection::Schema` uses a plain
  overwrite in `assign_section_to_document` (unlike `Raw`, which appends).
  Its dispatch arm also refuses a malformed section under Halt — see
  `schema_section_parser.rs`'s `first_error`.
- `is_section_keyword_token` now lists `SectionRaw` and `SectionSchema`
  (see Fixes and Problems).

`with_compact_tokens` takes the sections straight from compact tokens: `sections_from_compact` mirrors `extract_section` and `pack_section_tokens` and builds each token once, into its section, sized exactly. The unit test `compact_sections_match_full_sections` compares the two.

### `Compiler/Core/general_semantics_analyzer.rs`

**What it does:** Orchestrates every section's semantic analysis phase.

**Decisions:**
- `analyze_phase6b_raw` mirrors `analyze_phase6_independent` (`@DLM`)
  exactly — runs unconditionally after it, does not feed into or depend
  on any other phase.
- `analyze_phase7b_schema` runs straight after `@DATA`'s own phase,
  because `@SCHEMA` constrains `@DATA` and needs it analysed first. It only
  sees the unresolved AST; the post-resolution half lives in `DixLoader`.
- **An optional `Document`.** `with_document(&Document)` gives the analyzer the arena form of the
  file. A section whose analyzer has moved to the arena reads it from the document, and a section
  that has not moved reads the owned `DixScript` as before. `@RAW`, `@SECURITY`, `@SCHEMA` and
  `@DATA` and `@QUICKFUNCS` have moved. Their phases (`analyze_phase6b_raw`,
  `analyze_phase8_generated`, `analyze_phase7b_schema`, `analyze_phase7_data_driven` and
  `analyze_phase5_functions`) call the section analyzer's
  `analyze_doc` with the document's section and
  arena when one is attached, and the owned `analyze` (which copies into a scratch arena) when none
  is. `@SCHEMA` takes the `@DATA` section from the document too, and the indexes the `@DATA`
  analyzer builds are returned from the section that was read. Whether a section is present is decided by the same tree that is analyzed,
  and that includes the check that `@DLM` with an encryptor has a `@SECURITY` section. The
  constructors are unchanged, so the imports resolver, the language server and every test that
  builds the analyzer from an owned tree compile and behave as they did.
- **`@IMPORTS`, `@ENUMS` and `@DLM` are read from the tree that is read as well.** The document
  holds the owned types for them, so they need no arena entry point; three small helpers,
  `imports_section`, `enums_section` and `dlm_section`, return the document's section when one is
  attached and the owned tree's otherwise. The five places that read these sections use them: the
  imports in the semantic phase and in the resolution phase, the enums, the `@DLM` phase, and the
  `@DLM` that decides whether `@SECURITY` is required. Every section the orchestrator looks at now
  follows the one rule, so the owned export can go as soon as the last stage after the orchestrator has
  moved. For a file the loader produces the result is the same as before. For a pair that disagrees on
  purpose, the `@DLM` of the document now decides whether an encryptor needs a `@SECURITY` section; it
  used to be the `@DLM` of the owned tree.
- The analyzer does not check that the document and the owned tree describe the same file. A pair
  that disagrees is analysed as a mixture of both, and two tests build such a pair on purpose to
  show which half a section reads.
- **The loader gives it an empty owned tree.** Every section is read from the document when one is
  attached, and the constructors only store the owned tree, so the loader passes `DixScript::new()`
  and does not export the document. That is only the same as passing the export if no section is
  still read from the tree, so `the_analyzer_reads_only_the_document_when_it_has_one` in
  `tests/loader_document.rs` compares the verdict, every error and warning, and the symbol table
  of two analyses of one document, one with its export and one with the empty tree. It runs on 21
  crafted sources in strict and in lenient mode and on 78 corpus files (the four `*_cloud_*` files
  wait for a network timeout and one file over 100 KB adds no section, so they are left out), each
  analysis with an error manager of its own. A single change that makes the enums, imports or
  `@DLM` section read the owned tree again is caught by it.

### `Compiler/VersionControl/version_constraints.rs` and `version_manager.rs`

**What they do:** `version_constraints.rs` validates a file's declared
`@CONFIG` `features` list against the set of recognized section names.
`version_manager.rs` tracks which features a given DixScript language
version actually supports, and gates individual tokens/sections against
that.

**Decisions:** see Fixes and Problems below — both files had a hardcoded
section-name list that needed `"raw"`/`"raw_section"` added, found while
wiring the feature gate through, not part of any pre-existing plan.

**Reading the Document.** `VersionConstraints::validate_script_doc(&Document)` does the validation of
`validate_script(&DixScript)` for a file held as a `Document`, and the orchestrator's version phase
calls it when a document is attached. Both are one skeleton, `validate_sections`, that takes the
`@CONFIG`, `@DLM`, the presence of `@IMPORTS` and `@ENUMS` (all the same owned types in a document) and
a `Deep` value holding `@QUICKFUNCS` and `@DATA` in whichever form the caller has. Only those two are
looked into, and only for the parameters of each function and the top-level kind of each value.
- **The leaf scans are written once for each form instead of copying a section into an arena to scan
  it once.** Each is a loop over the entries with a handful of field tests. Copying all of `@DATA` into
  an arena to run it would cost far more than the scan, and the language server, which has no
  document, would pay for it on every analysis. The messages are shared by `call_in_data` and two
  constants.
- **`TypeSystemManager::validate_doc_quick_function_signature` is the arena form of the signature check.**
  It copies out only the value of a default, to be typed by the code the owned form uses, and never
  touches a body. Both forms dropped the two checks that could not fail, a return type and a parameter
  type being tested with `is_valid_data_type`, which returns true for every type.
- **The scan for calls in `@DATA` runs only when quick functions are not available**, since that is the
  only case in which a call is an error, instead of testing every value either way.
- **Two small costs went.** `is_valid_section_list` built a set of eight strings on each call and is a
  `match` now; `VersionManager::supports_feature` allocated a `String` to look a `&str` up in a set of
  `String`s and no longer does.

**Dead code removed.** Everything below had no reference anywhere in the workspace (the library, its
tests and benches, every sibling crate, and the docs), was a check that always passed, or was a
duplicate:
- `VersionConstraints`: `with_forward_compat`, and with it the `forward_compat_manager` field and the two
  branches only it could reach (`handle_unknown_feature` and the unknown-section fallback of
  `is_valid_section_type`); `is_valid_value_type`, `is_valid_default_value`, `is_valid_type_annotation`
  (it returned true for any argument), `requires_advanced_mode`, `is_valid_function_type`,
  `is_valid_static_method_call`, `is_valid_instance_method_call`, `is_valid_dix_function_call`,
  `validate_quick_function_signature` and `validate_data_entry` (their work is in the skeleton now).
- `VersionManager`: `validate_script_features`, `supports_feature_control`, `supports_dual_parsers`,
  `get_recommended_parser`, and `get_current_version`, a deprecated duplicate of `current_version`
  whose callers (the lexer, `ForwardCompatibilityManager` and `VersionConstraints`) now call that.
- `ValidationResult`: the `warnings` and `detected_version` fields, which nothing ever set, and the
  parts of its `Display` that printed them.

**Tests:** `tests/version_constraints_document.rs`.

**Language version 2.0.0.** The manager knows two language versions, 1.0.0 and
2.0.0, and a file picks one with `@CONFIG` `version`. They are the same language
except for the DLM codecs: bzip2 and lzma are valid in 1.0.0 and invalid in 2.0.0.
- The per-version feature set carries one key per codec (`dlm_codec_gzip` in both,
  `dlm_codec_bzip2` and `dlm_codec_lzma` in 1.0.0 only). `is_valid_dlm_module` reads
  those keys, so a 2.0.0 file that names a removed codec fails the version check with
  a message that says it was removed. A 1.0.0 file passes the version check and is
  stopped later by the DLM analyzer (`DLM004`), because the codecs no longer exist in
  the implementation for either version.
- `is_compatible_with(v)` now means "this manager can read files up to version v".
  It used to be an exact match against a set that only held 1.0.0.
- `VersionConstraints::get_version_constraints` keeps `SupportedDLMModules` as what
  actually runs (gzip) and adds `RemovedDLMModules` for tooling that wants to explain
  a removed codec.
- The defaults did not move. `OperationalSettings`, the config schema defaults, the
  minimal config and the manager's fallback are all still 1.0.0, because tests assert
  on them. A file opts into 2.0.0 by declaring it. Moving the defaults is a separate
  step that also has to move those tests.
- The manager is a process-wide singleton set when a file's `@CONFIG` is processed.
  Compiling files that declare different versions on different threads can see the
  other file's version for the codec check. The outcome is the same either way (both
  versions end in an error for a removed codec), only the message differs. The new
  unit tests build their own `VersionManager` and use the pure helpers so they never
  touch the singleton.

### `Compiler/VersionControl/forward_compatibility_manager.rs`

**What it does:** Forward Compatibility Manager - Handles unknown features from future versions.

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `Compiler/AST/mod.rs`

**What it does:** Declares the AST submodules and re-exports their types flat, so
`Compiler::AST::Value` and `Compiler::AST::DixScript` are the usual paths. `pub mod arena;`
is declared here and is the one submodule that is not re-exported flat, so it is reached as
`Compiler::AST::arena`. Its types are documented in `docs/dixscript/arena-ast.md`.

**Decisions:**
- The arena is not re-exported flat, so its names (`Arena`, `Document`, `ValueNode`) cannot
  collide with the owned AST names.
- The module documentation now says that `arena` exists and which parsers use it so far (the
  the five section parsers).

### `Compiler/Core/SectionParsers/security_section_parser.rs`

**What it does:** Parses the `@SECURITY(...)` section into a `SecuritySection`: blocks such as
`encryption -> { mode = "password" }`, each holding `key = value` fields whose values are string,
integer, long, float, double, boolean, hex colour, `null` or `auto`.

**Decisions:**
- `parse_section_doc` is the real parse and returns the `DocSecurity` section with its nodes left in the
  parser's own arena, and `into_arena` returns that arena. `parse_section` is a wrapper that exports,
  so existing callers are unchanged, and `general_parser.rs` uses the first two to merge the arenas.
- This is the first parser built on the arena AST, as a pilot. The parser owns an `Arena`, builds
  every field value as a node there, keeps entries and fields as `DocSecurityEntry` and
  `DocSecurityField` records that hold the value ids, and exports the finished section once, at
  the end of `parse_section`. The public interface and the result are unchanged.
- It exports at the end of the section, rather than handing the arena on, because the sections are
  parsed in parallel and their arenas cannot yet be merged. Until a consumer reads a `Document`,
  this adds one export copy per section, so it is not faster than before. The `@SECURITY` section
  is small, so the cost is small too.
- `parse_security_value` reads the current token through a copy of the shared token slice, so the
  token does not borrow the parser and the arena can be borrowed mutably while it is read.
- The end-of-file token is a module-level `static` shared by `current()` and
  `parse_security_value`.
- The public items now carry doc comments, and the module documentation describes the arena.

**Tests:** `tests/security_section_tests.rs`. The conversion was checked against the original
parser with a before and after dump (see Fixes and Problems below), and the same ten tests pass on
both.

### `Compiler/Core/SectionParsers/imports_section_parser.rs`

**What it does:** Parser for the `@IMPORTS(...)` section.

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `Compiler/Core/SectionParsers/dlm_section_parser.rs`

**What it does:** Parser for the `@DLM(...)` section.

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `Compiler/Core/SectionParsers/enums_section_parser.rs`

**What it does:** Parser for the `@ENUMS(...)` section.

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `tests/security_section_tests.rs`

**What it does:** Pins the behaviour of the `@SECURITY` parser, which had no tests of its own. It
runs the loader's first four stages (tokenize, split `@CONFIG`, process `@CONFIG`, parse) with an
isolated error manager so the parse diagnostics can be read back. The tests cover a plain section
with exact positions, every scalar value kind, optional commas between blocks and a trailing field
comma, an empty section and an empty block, that block names are not validated by the parser,
seven malformed inputs under `halt` (each must give no section and report the right message),
the `Value::Error` stand-in for a missing value under `continue` and `recover`, recovery skipping
to the next good entry, recovery around two bad values, and every `@SECURITY` section in the
corpus.

**Decisions:**
- Every expectation was taken from the original, pre-arena parser's output, and the tests were
  run against that parser as well as the converted one.
- Positions are pinned exactly in the cases where a position is the point (a plain section, the
  error-value cases). The scalar test compares the printed value and the value kind.
- The recover and continue cases put a three-line `@CONFIG` header in front, which shifts every
  source line by three.

**Tests:** `cargo test -p dixscript --test security_section_tests`. Ten tests, all passing on
Rust 1.75.

### `tests/raw_parser_tests.rs`

**What it does:** Pins the behaviour of the `@RAW` parser itself. `raw_section_tests.rs` reaches
the parser only through `DixLoader`, which cannot show source positions, what each error strategy
does with malformed input, or the diagnostics. The helper runs the loader's first four stages
(tokenize, split `@CONFIG`, process `@CONFIG`, parse) with an isolated error manager so the parse
diagnostics can be read back. The fourteen tests cover a full block with exact positions and the
content payload read back through its byte range, every scalar value kind with positions, an empty
section, optional commas between entries and after the last field, two sections in one file, the
`Value::Error` stand-in for a missing value under `continue` and `recover`, `halt` giving up on a
malformed block, a missing brace under each strategy, duplicate `meta_data` and `content` blocks,
an unknown key, an unclosed section, a `content` that is not a raw block, and a missing comma
between fields.

**Decisions:**
- Every expectation was taken from the original, pre-arena parser's output, and the tests were run
  against that parser as well as the converted one.
- The payload is compared through the `content` token's byte range into the parsed source, not
  through absolute offsets, because the offsets depend on the length of the `@CONFIG` header.
- The `continue` and `recover` cases put a fourth line in the `@CONFIG` header (the
  `error_handling` key), which shifts every source line by one compared with the `halt` cases.

**Tests:** `cargo test -p dixscript --test raw_parser_tests`. Fourteen tests, all passing on Rust
1.75.

### `tests/schema_parser_tests.rs`

**What it does:** Pins the behaviour of the `@SCHEMA` parser itself. `schema_section_tests.rs`
reaches the parser only through `DixLoader`. The helper is the same as in `raw_parser_tests.rs`,
except that it returns the error the parser raised, which is what the `halt` strategy does with a
malformed `@SCHEMA`. The ten tests cover literal arguments of every kind with exact positions,
negative numbers as single literals, an empty argument list and an empty section, dotted paths and
keyword path segments, optional commas between fields, ten fields in order, eleven malformed inputs
under `halt` (each checked against the full message with its line and column), `continue` against
`recover` after a bad field, a bad argument under both, and an unclosed section keeping its fields.

**Decisions:**
- Every expectation was taken from the original, pre-arena parser's output, and the tests were run
  against that parser as well as the converted one.
- The `halt` messages are checked in full, with line and column, because the message is what the
  user sees and `first_error()` is the only thing that makes `GeneralParser` raise it.
- The tests record that `continue` ends the section at the first bad field, while `recover` resumes
  at the next one. They record the behaviour that existed and do not change it.

**Tests:** `cargo test -p dixscript --test schema_parser_tests`. Ten tests, all passing on Rust
1.75.

### `tests/data_parser_tests.rs`

**What it does:** Pins the behaviour of the `@DATA` parser itself. The loader tests reach it only
through `DixLoader`, which cannot show what each error strategy does with malformed input or
which diagnostics are reported. The helper runs the loader's first four stages with an isolated
error manager and sets the strategy on the settings after `@CONFIG` is processed, so the sources
carry no `error_handling` key. Each of the 35 tests prints the parsed section with the owned
`Display` and compares it, and the sorted diagnostic messages, with the recorded text, under one
to three strategies (61 runs). One case also pins the section's `Debug` text, which holds every
source position.

**Decisions:**
- The cases cover every value kind and sign, every type annotation form including the fused `>>=`,
  nested arrays, objects and tuples, group arrays and tables, calls (local and imported) with
  arguments of every expression kind, entries without commas, a flat property after grouped data,
  missing values, unclosed arrays, objects and calls, bad object properties and annotations, the
  nesting depth limit, an unclosed section, a missing opening parenthesis, and stray tokens.
- **The `does_not_leak` and `keep_their_own` tests are the point of the file.** Each puts a list
  that fails (or succeeds) inside another list of the same or another kind: an array in an array,
  an object in an object, a tuple in an array, a call in a call, a call in an array in a call, an
  imported call in an array. They check that the enclosing list holds only its own children.
- The expectations were recorded from the converted parser and checked against the output of the
  original parser, which is byte for byte the same on all 61 runs.

**Tests:** `cargo test -p dixscript --test data_parser_tests`. 35 tests, all passing on Rust 1.75.
Nine deliberate bugs were injected to check them (see the Fixes entry below).

### `tests/quickfuncs_parser_tests.rs`

**What it does:** Pins the behaviour of the `@QUICKFUNCS` parser itself. The loader tests reach it
only through `DixLoader`, which cannot show what each error strategy does with malformed input or
which diagnostics are reported. The helper is the same as in `data_parser_tests.rs`. Each of the 41
tests prints the parsed section with the owned `Display` and compares it, and the sorted
diagnostic messages, with the recorded text, under one to three strategies (70 runs). One case
also pins the section's `Debug` text, which holds every source position.

**Decisions:**
- The cases cover the function signatures (return types, scopes, parameter defaults), every
  statement kind, the `if`/`elif`/`else` chain and nested blocks, `chk` switches with `miss` and
  nested switches, operator precedence, unary operators and ternaries, postfix chains, calls,
  every literal, containers and constructors, interpolated strings, lambdas, the nesting depth
  limits, and malformed input in each construct under all three strategies.
- **The `does_not_leak` and `keep_their_own` tests are the point of the file.** They put a list
  that fails (or succeeds) inside another list: an array in an array, an object in an object, a
  tuple in an array, a call in a call, a call in an array in a call, a statement block in a
  statement block, and a lambda block in a block. They check that the enclosing list holds only its
  own children.
- The expectations were recorded from the converted parser and checked against the output of the
  original parser, which is byte for byte the same on all 70 runs.

**Tests:** `cargo test -p dixscript --test quickfuncs_parser_tests`. 41 tests, all passing on Rust
1.75. Ten deliberate bugs were injected to check them (see the Fixes entry below).

### `tests/raw_analyzer_document.rs`

**What it does:** Pins the diagnostics of the `@RAW` analyzer and checks that it gives the same ones
when it reads a `Document` as when it reads the owned tree. The loader tests in
`raw_section_tests.rs` mostly check only that a source is accepted or rejected, so they do not show
which diagnostics were produced.

**Decisions:**
- **Twenty sources, three strategies.** Each source exercises one check: every error code
  `RAW001` to `RAW008`, both warnings, the types `size`, `checksum` and `threads` may take, a blank
  id, an id that is not a string, a repeated key, and `@RAW` next to `@DATA` and `@QUICKFUNCS`. The
  comparison test runs each under `halt`, `continue` and `recover`, with and without a document, and
  compares success, errors, warnings, positions, the per-section results and what reached the error
  manager (60 comparisons).
- **The expected ids were recorded, not derived.** The table in
  `raw_diagnostic_matrix_matches_the_recording` was written from the output of the analyzer before it
  moved, captured by the before and after harness (see the last Fixes entry). One row shows that
  `halt` stops after the first block with errors and so never reaches the duplicate checks, and a
  second test shows `continue` going on to report them.
- **Two tests build a document and an owned tree that disagree on purpose.** One has duplicate ids
  in the document and no blocks in the tree, the other the reverse. Nothing else can show which half
  the analyzer reads, because for a matching pair the answers are the same.
- The helpers `DocRawBlock::id` and `format` are compared with the owned `RawBlock::id` and `format`
  on every block of every source, and a repeated key shows that the first one wins on both sides.

**Tests:** `cargo test -p dixscript --test raw_analyzer_document`. 11 tests, all passing on Rust
1.75. Eleven deliberate bugs were injected to check them (see the last Fixes entry).

### `Compiler/Core/SectionAnalyzers/quickfuncs_section_analyzer.rs`

**What it does:** Checks the `@QUICKFUNCS` section: function names, parameters and defaults, return
types and scopes, body size and nesting, every statement and expression form, variable declaration
and assignment rules, collection limits, call arity, enum and namespace access, unused variables and
unreachable return paths. It records the qualified identifier resolutions the enhancer reads, and it
registers each function (except a name defined twice) in the symbol table. About 80 error and warning
codes are reachable from text or from hand-built input.

**Decisions:**
- **One implementation, two entry points.** `analyze_doc(&DocQuickFuncs, &Arena, ...)` holds the
  checks and reads statements, expressions and values through the arena. `analyze(&QuickFuncsSection,
  ...)` stays for callers that only have an owned `DixScript`: it copies the section into a scratch
  arena and calls `analyze_doc`, so the two cannot disagree.
- **Types are inferred with the arena entry points of `TypeInferenceVisitor`.** The owned entry points
  are wrappers over them now and are used by the language server.
- **The arena is passed down as an argument** (31 validators take it), as in the `@DATA` analyzer.
- **Resolutions are keyed by position and name parts, not by node,** so the map the enhancer reads is
  the same whichever tree was analyzed.
- **A default value is copied out of the arena** when a function is registered, because the symbol
  table keeps `ParameterInfo.default_value` as the owned `Expression`.
- **Three codes cannot be reached and are left as they are.** `QFUNC003B` and `QFUNC007` check that a
  data type is valid, and every data type is. `QFUNC073` checks the depth budget, but the statement
  nesting limit (50) stops the recursion long before the budget (100 or more) can run out.
- **Two things in the output depend on hash order and are not changed here.** The "Valid values",
  "Available functions" and "Available enums" suggestions list names in the order of a `HashMap`, and
  the cycle detector starts each reported cycle from a different function on each run. Tests and the
  verification harness normalize both. Sorting them in the analyzer would make the diagnostics
  deterministic.

**Tests:** `tests/quickfuncs_parser_tests.rs` (the parser) and `tests/quickfuncs_analyzer_document.rs`
(diagnostics, resolutions and registered functions, on both paths).

### `Compiler/Core/SectionAnalyzers/enums_section_analyzer.rs`

**What it does:** Semantic validation of the @ENUMS section and symbol table population.

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `Compiler/Core/SectionAnalyzers/imports_section_analyzer.rs`

**What it does:** Semantic validation of the @IMPORTS section.

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `Compiler/Core/Functions/call_collector.rs` and `cycle_detector.rs`

The call collector walks every function and adds a call edge for each call to a function that is not a
local; the cycle detector builds the graph from it, reports cycles and calls to functions that do not
exist. Both now read the arena (`analyze_function_doc`, `validate_function_calls_doc`,
`get_execution_order_doc`) and keep their owned entry points as wrappers that copy into a scratch arena.
The `@QUICKFUNCS` analyzer is their only caller.

### `Compiler/Core/Functions/cycle_detector.rs`

**What it does:** Detects call cycles among QuickFuncs before they run.

**Decisions:**
- Adds the private `log_debug_with`, gated like `log_debug` (a debug mode of Regular or above) and adding the same `[Cycle Detector]` prefix.
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `tests/data_analyzer_document.rs`

**What it does:** Pins the diagnostics, the two indexes and the symbol table entries of the `@DATA`
analyzer, and checks that it gives the same ones when it reads a `Document` as when it reads the
owned tree. The parser tests in `data_parser_tests.rs` stop at the parse, and the loader tests only
ask whether a file is accepted.

**Decisions:**
- **Forty-nine parsed sources, three strategies.** They cover all 17 `@DATA` error codes except the
  ones the parser cannot produce, the nesting limit on both sides of the boundary, mixed and nested
  arrays, group arrays, tables, typed and untyped properties, null values, enums with and without a
  namespace, function calls, constructors and short-name indexing. The comparison test runs each
  with and without a document (147 comparisons) and also compares the indexes.
- **The expected output was recorded, not derived.** `RECORDING` holds, per source, the section's
  diagnostics, the short-name index, the type index and the registered variables, written from the
  analyzer before it moved (63 cases: one under `continue` per source, and one under `halt` or
  `recover` where that strategy changes something).
- **Twenty-one sections are built by hand,** for the branches the parser cannot reach. `HAND_RECORDING`
  holds the recorded output of each under three strategies (63 blocks), and the test runs every one
  through `analyze` and through `analyze_doc`.
- Two tests build a document and an owned tree that disagree on purpose, as the other analyzer
  tests do, and a third takes the document of one file and the tree of another to show that the
  indexes describe the section that was read.

**Tests:** `cargo test -p dixscript --test data_analyzer_document`. 11 tests, all passing on Rust
1.75. Eighteen deliberate bugs were injected to check them (see the last Fixes entry).

### `tests/quickfuncs_analyzer_document.rs`

**What it does:** Pins the diagnostics, the qualified identifier resolutions and the registered
functions of the `@QUICKFUNCS` analyzer, and checks that it gives the same ones when it reads a
`Document` as when it reads the owned tree.

**Decisions:**
- **Fifty-nine parsed sources, three strategies,** covering 79 of the 83 codes together with the
  hand-built sections. The three largest sources are built by code instead of written out.
- **Nine sections are built by hand,** for the checks the parser prevents: invalid names, operators and
  types, `ObjectCreation` statements (the parser never produces them), imported namespaces and enums
  from a pre-populated symbol table, and an expression deeper than the depth budget. `HAND_RECORDING`
  holds the recorded output of each under three strategies (27 blocks), and every one runs through
  `analyze` and through `analyze_doc`.
- **The two hash-order effects are normalized** in the same way as in the harness that made the
  recording, so the test is not flaky. It passed eight runs in a row.
- Two tests build a document and an owned tree that disagree on purpose, and others show that the
  resolutions and the registered functions come from the section that was read.
- **Eighteen tests were added after the bug injection** (see the last Fixes entry), because the first
  13 left most injected bugs unnoticed. They pin the edge of each size limit (the largest accepted
  size and one more), the expression depth budget (the smallest nesting that is refused, 110 for a
  declaration or return, 100 for a log in a short body, 120 in a body of 200 statements), a call in each
  of 27 kinds of construct reaching the call graph, local names that must not become calls, a
  variable used in each of 32 kinds of construct not being reported as unused, the error manager's
  records for undefined callees and cycles with their positions, the owned entry points of
  `CycleDetectionValidator` and `FunctionCallCollector`, a hand-built section for the calls the parser
  cannot write, and the halt and feature branches of the orchestrator.

**Tests:** `cargo test -p dixscript --test quickfuncs_analyzer_document`. 31 tests, all passing on Rust 1.75.

### `tests/security_analyzer_document.rs`

**What it does:** Pins the diagnostics of the `@SECURITY` analyzer and checks that it gives the same
ones when it reads a `Document` as when it reads the owned tree. The parser tests in
`security_section_tests.rs` stop at the parse, so nothing else showed which warnings an analysis
produced.

**Decisions:**
- **Thirty-eight sources, three strategies.** The sources cover every warning `SEC_WARN001` to
  `SEC_WARN008`, all three modes, every algorithm class, the key derivation parameters (too low, the
  wrong type, a long), keystore ranges at both ends, upper case block names, repeated keys, repeated
  blocks, and `@SECURITY` next to `@DATA`, `@RAW` and `@DLM`. The comparison test runs each with and
  without a document under `halt`, `continue` and `recover` (114 comparisons).
- **The expected warnings were recorded, not derived.** The `RECORDING` table was written from the
  output of the analyzer before it moved, captured by the before and after harness (see the last
  Fixes entry). The strategy changes nothing here because the analyzer only warns, so each source
  has one recorded case.
- **`SEM0002` is reached through a pair that disagrees.** The parser adds a default `@SECURITY`
  section when `@DLM` asks for an encryptor, so a parsed file never lacks one. The test takes the
  section away from the owned tree, or attaches a document that has none, to show that the check
  reads the same tree as the section.
- Two tests build a document and an owned tree that disagree on purpose, one in each direction, as
  `raw_analyzer_document.rs` does.

**Tests:** `cargo test -p dixscript --test security_analyzer_document`. 12 tests, all passing on Rust
1.75. Eleven deliberate bugs were injected to check them (see the last Fixes entry).

### `tests/schema_analyzer_document.rs`

**What it does:** Pins the diagnostics of the `@SCHEMA` analyzer and checks that it gives the same
ones when it reads a `Document` as when it reads the owned tree, through all three entry points.

**Decisions:**
- **Thirty-one sources, three strategies.** The sources cover every error `SCH001` to `SCH007` and
  the empty-schema warning, every value kind the analyzer classifies (integer, long, float, double,
  string, bool, hex, date, timestamp, array, object, tuple, blob, regex, enum, null and a deferred
  call), every path form (a property, an object, a table, a group array and a prefix of either),
  explicit type annotations, repeated data names, unicode string lengths, and a QuickFunc value that
  is only known after resolution. The comparison test runs each with and without a document (93
  comparisons), and a second test compares `analyze`, `analyze_doc` and `validate_resolved`.
- **The expected diagnostics were recorded, not derived.** The `RECORDING` table has a case per
  source under `continue`, plus one under `halt` or `recover` where that strategy changes the
  outcome (49 cases). It was written from the output of the analyzer before it moved.
- **Two inputs are built by hand.** No parser produces a `NestedArray` value, so the recording can
  never reach that arm, and the long-value range test needs a number the recording did not hold. Both
  are written as explicit tests.
- Four tests build a document and an owned tree that disagree, for the schema and for the data, in
  each direction.

**Tests:** `cargo test -p dixscript --test schema_analyzer_document`. 17 tests, all passing on Rust
1.75. Twenty-two deliberate bugs were injected to check them (see the last Fixes entry).

### `Compiler/Core/SectionEnhancers/qualified_identifier_resolver.rs`

**What it does:** Replaces the qualified identifiers in function bodies with the node semantic
analysis found each one to be: a local or imported enum access, a static call or constant, an
imported function call, an instance method call or a property chain, or a namespace enum reference.
When no resolution was recorded (the analyzer does not visit lambda bodies) it chooses by shape: a
two part call on a static object is a static call, any other two part call is an instance method
call, a longer call is a call of a function with a dotted name, and a name with no arguments is a
property chain.

**Decisions:**
- **One implementation, over the arena.** `resolve_statement_list`, `resolve_statement_id` and
  `resolve_expression_id` read nodes through an `Arena` and allocate the nodes that replace them. The
  owned `resolve_statement`, `resolve_statements` and `resolve_expression` copy their argument into a
  scratch arena, call those and copy the result out, so the two cannot disagree.
- **A node whose children did not change is kept, not rebuilt.** The owned resolver rebuilt every
  node it walked. Here a node is allocated again only when a child id changed, so a body with nothing
  to resolve comes back as the same run of statement ids and uses no arena space. A qualified
  identifier always changes.
- **What the resolver does not enter is kept as it was.** Casts, built-in and static function calls,
  plain function calls, nested arrays, ranges and a quick function call written as a value are copied
  unchanged, so a qualified identifier inside one of them stays unresolved. That is what the owned
  resolver did and the recorded output depends on it.
- **A dotted identifier value with exactly one dot becomes an enum value;** one with two or more dots
  or none stays an identifier.

**Tests:** `tests/quickfuncs_enhancer_document.rs`.

### `Compiler/Core/SectionEnhancers/quickfuncs_ast_enhancer.rs`

**What it does:** Gives every parameter that has a type and no default the synthetic default of its
type, and runs the resolver over each function body. The resolver is built once per section, and only
when semantic analysis recorded at least one resolution.

**Decisions:**
- **`enhance_doc(&DocQuickFuncs, &mut Arena, Option<&SectionAnalysisResult>) -> DocQuickFuncs`
  holds the work.** The result shares every node that did not change with the input section, and the
  input section still means what it meant. `enhance(&QuickFuncsSection, ...)` copies into a scratch
  arena, calls it and copies the result out.
- **The default of a parameter comes from `TypeSystemManager::synthetic_parameter_default`,** which
  `apply_defaults_to_parameters` now calls too, so both produce the same value and write the same debug
  line. The default of a date is today's date and the default of a timestamp is the time of the run, so
  two runs of the same file differ in those two values.

**Tests:** `tests/quickfuncs_enhancer_document.rs`.

### `Compiler/Core/general_ast_enhancer.rs`

**What it does:** Runs the section enhancers over a copy of the owned tree and counts what they did.
Only `@QUICKFUNCS` has one.

**Decisions:**
- **`with_document(&mut Document)` makes the enhancer read the section from the document.** Whether
  there is a section is decided by the tree that is read, as in the semantic analyzer: with a document
  the document says, without one the owned tree does. The enhanced section is exported out of the
  document's arena and set in the copy of the owned tree; the rest of that tree is a clone, as before.
- **The document is `&mut` because the enhanced nodes are allocated in its arena, and the enhanced
  section is stored back.** The nodes are added after the existing ones and the document's
  `quick_functions` is replaced by the enhanced section, so the loader's `Document` carries the
  functions as they are after this stage and not as they parsed. The parsed function nodes stay in
  the arena, unreferenced, and every other section is untouched. The resolver in product mode
  registers the local functions from the stored section; the default mode still copies them from
  the owned tree.
- **`enhance_document` enhances a document and builds nothing else.** It is crate private. The loader
  has no owned tree to hand to `enhance`, and `enhance` clones the tree it is given and exports the
  enhanced section into the clone. `enhance_document` needs the document attached, enhances its
  section in place, stores it back, and leaves `enhanced_ast` in the result empty. The two share the
  routine that enhances the section (the exported copy is made only when there is an owned tree to
  put it in) and the end of the pass (the verdict, the log line, the result), so the log output of
  the two is the same.
- **Imported files and the language server still call `enhance` without a document,** so they take
  the owned path through a scratch arena.

**Tests:** `tests/quickfuncs_enhancer_document.rs`, which also checks the store-back, and
`tests/loader_document.rs`.

### `Compiler/Core/BinarySerialization/SectionWriters/config_section_writer.rs`

**What it does:** Writes @CONFIG section to binary format.

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `Compiler/Core/BinarySerialization/SectionWriters/enums_section_writer.rs`

**What it does:** Writes @ENUMS section to binary format.

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `Compiler/Core/Config/config_section_handler.rs`

**What it does:** Extracts and processes the @CONFIG section, then initialises VersionManager.

**Decisions:**
- Adds `log_info_with` and `log_warning_with`, which build their message only when a logger is attached. The eager private `log_warning` had no caller left and is removed.

### `Compiler/Extensions/type_system_manager.rs`

**What it does:** Type System Manager v1.0.0 - Pure functions for type operations.

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `Compiler/ImportsResolution/cloud_file_cache.rs`

**What it does:** Cache for cloud-downloaded imports.

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `Compiler/ImportsResolution/http_cloud_provider.rs`

**What it does:** HTTP/HTTPS cloud storage provider with retry logic and Dropbox direct-download support.

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `Compiler/Utilities/security_utilities.rs`

**What it does:** Security section utilities for DixScript.

**Decisions:**
- Log calls that built their message with `format!` now use the lazy `log_*_with` forms, so the message is built only when the line would be written. Measurements and checks are in the entry "Fixes and Problems: log messages are built only when they will be written".

### `tests/quickfuncs_enhancer_document.rs`

**What it does:** Pins the enhancer's output to what the owned-tree enhancer produced before the
change, and checks which tree is read.

**Decisions:**
- **The recording is a fingerprint, not the output.** `RECORDING` and `HAND_RECORDING` hold, for each
  crafted source and each hand-built case, the number of defaults applied and a 64 bit FNV-1a hash of
  the enhanced section's debug text, produced by running the original code. A failure prints the
  section. Quoted dates and timestamps are masked before hashing, because the default of a date or
  timestamp parameter is the day or time of the run; a separate test checks their shape.
- **The 25 crafted sources** cover static and instance calls, property chains, local enums, lambdas,
  values in collections, interpolation, control flow, typed, untyped and defaulted parameters, many
  functions, a file with no section and a file with an empty one. **The hand-built cases** (ten, in
  three modes each: the recorded resolutions, an analysis result with none, no analysis result) reach
  every resolution type, the fallback, a key that does not match, every expression, value and
  statement form the resolver walks and the ones it does not, and every parameter type.
- **Which tree is read is tested in both directions,** with a document and an owned tree that
  disagree on purpose.
- **Sharing is tested by counting:** a section with nothing to enhance leaves the arena exactly as
  large as it was, and only the path to a resolved identifier is allocated.
- **The store-back is tested on the 25 crafted sources.** After the enhancer has run through the
  document, the document exports the section the result carries and every other section is what the
  parse produced; the enhancement changes the section of 20 of the 25 (the number is pinned from a
  run of the code), and a document with no section stays without one.

**Tests:** `cargo test -p dixscript --test quickfuncs_enhancer_document`. 17 tests, all passing on
Rust 1.75.

### `tests/orchestrator_sections_document.rs`

**What it does:** Shows which tree the orchestrator reads `@IMPORTS`, `@ENUMS` and `@DLM` from. Each
test gives the analyzer an owned tree and a document that disagree on purpose, one with the section
and one without, attaches the document or not, and checks what the result holds.

**Decisions:**
- **Both directions for each section.** The document has it and the tree does not, then the other way
  round, each with the document attached and detached. A read that ignores the document, or ignores
  the tree, fails one of the four.
- **The feature checks are reached by switching the features after parsing,** because the parser itself
  refuses a section whose feature is off. The imports check runs in two phases, so the error is reported
  twice; the test pins that.
- **The encryptor requirement is reached by taking the generated `@SECURITY` section out** of the tree
  that is read, since the parser adds a default one whenever `@DLM` asks for an encryptor.
- **Equality with the code from before the change is not repeated here.** It was checked once, over the
  corpus and 75 crafted sources with the features on and off (see the Fixes entry).

**Tests:** `cargo test -p dixscript --test orchestrator_sections_document`. 7 tests, all passing on
Rust 1.75.

### `tests/version_constraints_document.rs`

**What it does:** Pins the result of `VersionConstraints` for six hand-built scripts under 24 `@CONFIG`
variants to what the code before the change gave, and checks that the owned and document forms agree.

**Decisions:**
- **The variants are the point.** The parser refuses a section whose feature is off, so the checks that
  gate sections on the `features` setting cannot be reached from text. The tests replace the config of
  a parsed or hand-built script with 24 variants instead: feature lists and strings, advanced and basic,
  unknown names, a number where a string belongs, first entry wins, versions, debug modes, no config and
  an empty one.
- **`RECORDING` holds, for each script, a fingerprint of its 24 result lines,** produced by running the
  original code, and the test checks it through both forms. The six scripts cover every shape of data
  entry (with a call in a table, a group and a plain property, and an empty path), quick function
  parameters with defaults that convert and that do not, every `@DLM` module and codec, and `@IMPORTS` and
  `@ENUMS` on their own and together with everything else.
- **The corpus is compared form against form** under the same 24 variants (84 files, and at least 200
  of the results are errors, so the variants do bite).
- **Which tree the version phase reads** is tested with an owned tree and a document that disagree.

**Tests:** `cargo test -p dixscript --test version_constraints_document`. 5 tests, all passing on Rust 1.75.

### `ErrorManager/error_manager.rs`

**What it does:** Thread-safe ErrorManager singleton and per-document isolated instances.

**Decisions:**
- New public `would_log(level)` and the four lazy forms `log_debug_with`, `log_info_with`, `log_warning_with` and `log_error_with`. A lazy form asks `would_log` first and builds the message only when the line would be written.
- The closure runs with the lock released, so a message that reads the manager while it is built cannot deadlock. `ErrorManagerInner::would_log` holds the two checks `write_log` starts with (output enabled, level not below the filter), so the two cannot drift apart.

### `Compiler/Core/Tokenizer/platform/mod.rs`

Routes the whitespace finder to the target's module. With `simd-lexer` it also routes `find_ident_end` on x86_64, where SSE2 is part of the baseline ABI (no runtime detection).

### `Compiler/Core/Tokenizer/platform/scalar.rs`

Byte-at-a-time finders: the fallback for other targets and the tail of the SIMD loops for the last bytes of a file.

### `Compiler/Core/Tokenizer/platform/x86_64.rs`

SSE2 only. `find_ident_end` (`simd-lexer`) classifies 16 bytes with three range or equality tests and takes the run length from `movemask`. There is no AVX2 path: a whole-build AVX2 test of the earlier prototype gained about 2 percent, and identifier runs rarely pass 16 bytes.

### `Compiler/Core/Tokenizer/platform/aarch64.rs`

NEON whitespace-end finder only. A NEON identifier scan and a `vshrn` position for this finder shipped behind `simd-lexer` and were removed on 2026-12-23: on GitHub's ubuntu-24.04-arm runner the feature was 2 to 13 percent slower on every input.

## Fixes and Problems

### `Compiler/VersionControl/version_constraints.rs`
- `is_valid_section_list`'s `valid_sections` set (used to validate
  `@CONFIG`'s `features -> "..."` list) was missing `"raw"`. Without this,
  `features -> "raw"` would have been rejected as an invalid features
  list even with every other part of `@RAW` correctly wired.

### `Compiler/VersionControl/version_manager.rs`
- `initialize_features_for_version` (the per-version feature set) was
  missing `"raw_section"`. Same class of problem as above, one layer
  down: without it, `@RAW` would never be considered a supported feature
  of version 1.0.0 at all, regardless of a file's own `@CONFIG`.
- The singleton was a `std::sync::LazyLock`, which needs Rust 1.80. It is now the
  crate's own `Lazy` (see [utilities.md](utilities.md)), so the manager builds on 1.75.
- A file that declared `version -> "2.0.0"` was accepted by the config schema (its
  version regex allows any `N.N.N`) but the manager silently treated it as 1.0.0, and
  `initialize_singletons` logged a version mismatch. 2.0.0 is now a real version.
- `Core/Tokenizer/lexer.rs` kept a fast path only for versions starting with `1.`.
  A manager at 2.0.0 would have sent every token down the slow per-token feature
  check. The fast path now covers `2.` as well.

### Adding `DixScript.raw` broke every other struct-literal construction site
- Real CI (`cargo bench --no-run`, the actual crate compiled with every
  file together) caught 11 more `DixScript { ... }` construction sites
  across 9 files that a per-file `rustc --crate-type lib` check cannot
  catch, because it never sees the other files that construct the same
  struct: `Compiler/Core/BinarySerialization/binary_unpacker.rs`,
  `Runtime/converter.rs` (x2), `Runtime/data_builder.rs`, `Runtime/merge.rs`,
  `Runtime/dix_data.rs` (x9, test helpers), `Runtime/array_homogenizer.rs`,
  `Runtime/dix_deserialize.rs`, `benches/runtime_benchmark.rs` (x2),
  `tests/runtime_tests.rs` (x2). All fixed the same way: `raw: Vec::new()`,
  since none of these code paths (binary deserialization, JSON/TOML-to-AST
  conversion, the programmatic AST builder, `mdix merge`, test fixtures)
  currently produce or need `@RAW` blocks. `mdix merge` specifically is a
  known, disclosed gap rather than a real fix — it doesn't merge `@RAW`
  blocks across sources at all yet; a real `merge_raw` (concatenate plus
  cross-source id/tag collision detection, mirroring `merge_data`) is real
  new work, not attempted here.
- `Utilities/token_debug_printer.rs`'s `format_token_type` match was
  non-exhaustive once `SectionRaw`/`RawContent` existed — same reason,
  a file this session's per-file checks never had a reason to open.
- `raw_section_parser.rs`'s `recover_to_entry_boundary` had a genuine bug
  a per-file check also missed, but for a different reason: `matches!(self.current().token_type, TokenType::Identifier(id) if ...)`
  tried to move a `String` out through a shared reference. The per-file
  check never got far enough to reach this, because `TokenType` itself
  couldn't resolve standalone — the borrow-check step never ran on code
  past an unresolved-type error, so this was masked by an error already
  being tolerated as "expected." Fixed with `TokenType::Identifier(ref id)`.
- Takeaway: single-file `rustc --crate-type lib` checks catch real syntax
  errors, but can both miss cross-file-only errors (this whole `raw` field
  gap) and mask real bugs behind an already-tolerated resolution error.
  Real CI is the only actual gate — every batch's verification note already
  said this, and this is the concrete case that shows why.

### `@SCHEMA` wiring, and the nick-nacks found while doing it
- `general_parser.rs`'s `is_section_keyword_token` listed neither
  `SectionRaw` nor (naturally) `SectionSchema`. That function decides where
  an unclosed section ends, so an `@RAW` following an unclosed section would
  have been swallowed as part of it. Both added.
- `config_token_splitter.rs`'s stop-scanning list for an unclosed `@CONFIG`
  was missing `SectionRaw`; added alongside `SectionSchema`.
- The lexer's `scan_raw_content_block` doc comment, `token.rs`'s
  `RawContent` doc comment, `raw.rs`'s `RawContent` doc comment, and
  `raw_section_analyzer.rs`'s `RAW003` suggestion all showed the wrong
  `---tag---` (trailing dashes) form — the very shorthand that misled the
  original `@RAW` tests and benchmark generator. Corrected to the real
  `---tag`-newline form from `others/raw_section_spec.md`.
- `config_schema.rs`'s `validate_features` allowlist did not contain `"raw"`
  (or `"schema"`), so `features -> "raw"` failed validation and was silently
  replaced by the default (`advanced`, which unlocks everything) — meaning
  `raw_section_allowed_with_explicit_feature` passed vacuously and never
  exercised the explicit-feature path. Both are now in the list. **Behaviour
  change to watch in CI:** that raw test now genuinely runs with
  `features = raw` only.
- `version_constraints.rs`'s `ValidFeatureControls` constraint list was
  missing `"raw"`; added with `"schema"`.
- Adding `DixScript.schema` touched the same 20 struct-literal construction
  sites `DixScript.raw` did (`schema: None`), found by grepping for
  `raw: Vec::new()` rather than waiting for CI. `DixScript::with_sections`
  gained a `schema` parameter (it has no callers).
- `SectionId::Schema` was appended after `Raw`, so no existing variant's
  numeric value moves.

### Open items
- `mdix-lsp/src/features/goto_definition.rs`'s `section_keyword_len` is an
  exhaustive `match` on `SectionId` with no wildcard and no `Raw` arm. It
  compiles today only because `mdix-lsp` depends on the published crates.io
  `dixscript` 1.0.0, which predates `Raw`. When that dependency moves to a
  release containing `Raw` and `Schema`, it will stop compiling. Not touched
  here: adding the arms now would break the current build.
- `mdix merge` does not merge `@SCHEMA` (same gap as `@RAW`).
- Editor support for `@SCHEMA` (VS Code grammar, LSP hover/semantic tokens)
  is not done.

### `Compiler/Utilities/identifier_pattern_analyzer.rs`

**What it does:** Looks ahead in the token stream to recognise identifier patterns
(for example whether a name is followed by a call).

**Fixes and Problems:**
- Two lookahead checks used `Option::is_none_or`, stable only since Rust 1.82. They are
  now `map_or(true, ..)`, which means the same thing and builds on 1.75.

### `Compiler/ImportsResolution/imports_resolver.rs`

**What it does:** Resolves `@IMPORTS` entries recursively, with cycle detection and
cloud download. For each imported file it reads the text, tokenizes and parses it, resolves the
file's own imports first, analyzes and enhances it, and registers its global functions (the
enhanced tree of each, with its parameter defaults) and its enums as a namespace of the symbol table.

**Decisions:**
- **An imported file is parsed to a `Document`, and the document is its only tree.**
  `read_and_parse_raw` calls `parse_document` and returns the document (`ParsedImport::Document`; a
  file with no content is `ParsedImport::Empty`). The recursion takes an `ImportInput`: a document
  this resolver parsed, or an owned tree that the caller of `resolve_imports` parsed. The nested
  imports and the seed namespaces are read from the file's `@IMPORTS` section, which both forms hold
  as the same owned type. `analyze_and_enhance` gives a document to
  `GeneralSemanticAnalyzer::with_document`, with an empty owned tree next to it because the
  constructor takes one, and enhances it in place with `GeneralAstEnhancer::enhance_document`, the
  path the loader takes for the main file. Before this, each imported file was exported to an owned
  tree after the parse, and the enhancer cloned that tree and exported its enhanced section into the
  clone.
- **Only what the namespace needs leaves the document.** A namespace holds owned functions, so the
  enhanced `@QUICKFUNCS` section is exported from the document, and `@ENUMS` (an owned type
  already) is cloned; nothing else of the file is copied. The `@CONFIG` section that the old code
  attached to the exported tree after the parse is gone, because `parse_document` already puts the
  config it was given in the document.
- **A file the caller parsed itself takes the owned path.** `resolve_imports`, which takes
  already parsed trees, gives the recursion `ImportInput::Owned`, so its analysis and enhancement go
  through the owned entry points as they always did. A file with no content has no document either,
  and is handled as an empty owned tree.
- **The two paths cannot show up in the result.** The document and the owned tree of an imported
  file agree by construction, so the namespaces and the errors are the same whichever way they were
  read; the tests pin the result and compare the two entry points with each other.
- **The change that dropped the owned tree is measured in the loader's entry.** It saves 5.1M
  instructions of 1,332M on the largest corpus file (see the Fixes and Problems entry on imported
  files).
- **The gain of the first change was small.** Callgrind on a debug build of the 5 file chemistry import chain counts
  1,294.8 million instructions before and 1,292.3 million after, about 0.2% fewer, which is within what
  the harness itself spends. Nothing else was measured.

**Fixes and Problems:**
- The cloud-import error path used `Result::inspect_err` (Rust 1.76). It is now
  `map_err` with the same side effect that returns the error unchanged, which builds
  on 1.75.

**Tests:** `tests/imports_resolver_document.rs`.

Imported files are tokenized with `tokenize_compact` and parsed the same way as in the loader.

### `tests/imports_resolver_document.rs`

**What it does:** Pins what `ImportsResolver` registers for 16 crafted files, and checks that the
two ways in give the same namespaces.

**Decisions:**
- **The files are written to a temporary directory at run time,** because the resolver reads imports
  from disk. The directory is replaced by `<DIR>` in everything that is fingerprinted, since the error
  messages carry absolute paths.
- **`RECORDING` holds, for each file, the number of namespaces, the number of errors and a 64 bit FNV-1a
  hash of the dump,** which was produced by running the original code. The dump is the namespaces in
  full (every function with its signature and enhanced tree, every enum, the local imports) and the
  sorted imports errors. It is checked with the main file's analyzer given its own document and not.
- **The 16 files** are a library with global and scoped functions, a default value, a lambda and an
  enum; files that import it directly, twice over (a diamond) and through each other; an empty, a
  missing, an unparsable and an unanalyzable import; a file that imports itself; and one file with
  a good import, a bad one and a good one after it.
- **The caller-parsed entry point is compared with the resolver reading the files itself** for two of
  them, which is the only place the owned path is exercised on files with nested imports.

**Tests:** `cargo test -p dixscript --test imports_resolver_document`. 5 tests, all passing on
Rust 1.75.

### `Utilities/parser_collection_helper.rs`

**What it does:** Up-front capacities for the vectors the section parsers build.
`section_estimate` sizes the one vector that holds a whole section and is not capped.
`bounded_estimate` and the four `estimate_*_count` helpers size vectors inside a
construct and are capped at `MAX_RESERVED_ELEMENTS` (16).

**Decisions:**
- A parser knows the length of its whole token stream, not the size of the construct it
  is parsing. Sizing every vector from the stream length reserved thousands of elements
  for each call argument list, array, object and statement block. Compiling the 445 KB
  `elements_database.mdix` requested 7.50 GB. With the cap it requests 159 MB.
- The four `parse_section` sites (data entries, quickfuncs functions, DLM modules, enum
  declarations) keep the uncapped estimate. There the stream length is a fair guide and
  the reservation happens once per section.
- 16 comes from the experiment in `arena-ast.md`. No other value was measured.

**Tests:** `cargo test -p dixscript --lib parser_collection_helper`, and the allocation
budget test below.

### `Compiler/Core/SectionParsers/` (data, dlm, enums, quickfuncs)

**What it does:** One parser per section: `data_section_parser.rs` for `@DATA` (it has its own
section below), `quickfuncs_section_parser.rs` for `@QUICKFUNCS` (it has its own section below),
`dlm_section_parser.rs` for `@DLM` and `enums_section_parser.rs` for `@ENUMS`.

**Decisions:**
- Every token-length-derived reservation goes through the shared helper above.
  `parse_section` uses `section_estimate`, nested constructs use the capped estimates.
    This was the only change in the `@DLM` and `@ENUMS` files, so their parsing logic is
  untouched.

### `Compiler/Core/SectionParsers/data_section_parser.rs`

**What it does:** Parses one `@DATA(...)` into a `DataSection`: simple properties, table
properties, group arrays and object properties, with scalars, arrays, objects, tuple, blob and
regex constructors, identifiers, enum values and function calls (local and imported) as values.

**Decisions:**
- `parse_section_doc` is the real parse and returns the `DocData` section with its nodes left in the
  parser's own arena, and `into_arena` returns that arena. `parse_section` is a wrapper that exports,
  so existing callers are unchanged, and `general_parser.rs` uses the first two to merge the arenas.
- This is the fourth parser built on the arena AST. The parser owns an `Arena`, builds every value
  and expression there as a node, keeps the entries as `DocDataEntry` records that hold the ids,
  and exports the finished section once, at the end of `parse_section`, through
  `DocData::export`. The public interface and the result are unchanged.
- **Lists use scratch stacks.** A list is complete only when its closing token is reached, so
  array literals, tuple constructors and group arrays push the ids of their finished children on
  `scratch_values`, object literals push `ObjectPropNode`s on `scratch_props`, and the four call
  forms push `ExprId`s on `scratch_exprs`. The list is stored in the arena once, with
  `alloc_value_list`, `alloc_prop_list` or `alloc_expr_list`. This avoids a temporary `Vec` per
  list, which the owned parser had to allocate and keep.
- **Every way out of a list truncates its stack.** A list parser is a thin wrapper that records
  the stack height, calls the real parser (`..._inner(base)`) and truncates back to the height
  whatever the result is. The parser has many early returns, and a list that failed part way
  must not leave entries for the list that encloses it. The enclosing list would take them as its
  own children, and because the leaked ids name nodes that already contain the same ids, the
  exported tree grows exponentially. The tests below show it: with the truncation removed, a
  66-deep array exhausts memory.
- `current()` and `peek_ahead()` return `&'a Token`, a reference into the token slice and not
  into the parser, so a token can be held while the arena is written. That is why the
  conversion needed no copies of the current token.
- A function call in a value position builds a `ValueNode::QuickFuncCall` whose arguments are
  expressions, and an argument that is a literal builds two nodes, a value and an expression
  that wraps it (`expr_value`). The fallbacks that the owned parser wrote as `unwrap_or(...)`
  build their node only when it is needed (`expr_value_or`).
- A call that fails part way leaves its nodes unreferenced in the arena. This is harmless: the
  arena is append-only and is dropped with the parser.
- The public items now carry doc comments, the module documentation describes the arena and the
  scratch stacks, and the em dashes were removed from the comments.

**Tests:** `tests/data_parser_tests.rs` pins the parser itself. Every file in `mdix_files/` that
compiles also goes through this parser in `tests/arena_roundtrip.rs`, `tests/arena_document.rs`
and `tests/arena_document_display.rs`.

### `Compiler/Core/SectionParsers/quickfuncs_section_parser.rs`

**What it does:** Parses one `@QUICKFUNCS(...)` into a `QuickFuncsSection`: functions of the form
`~name<type> => scope (parameters) { body }`. A body holds statements (`let` and `const`,
assignments, `log:`, `if:`/`elif:`/`else`, `chk:` switches with a `miss` case, `return` and
expression statements). They are built from an operator-precedence expression parser with unary
operators, ternaries, postfix chains (members, indexes, calls), literals, arrays, objects, tuple,
blob and regex constructors, interpolated strings and lambdas.

**Decisions:**
- `parse_section_doc` is the real parse and returns the `DocQuickFuncs` section with its nodes left in the
  parser's own arena, and `into_arena` returns that arena. `parse_section` is a wrapper that exports,
  so existing callers are unchanged, and `general_parser.rs` uses the first two to merge the arenas.
- This is the fifth and last section parser built on the arena AST. The parser owns an `Arena`,
  builds every value, expression and statement there as a node, keeps the functions as
  `DocQuickFunction` records that hold the ids, and exports the finished section once, at the end
  of `parse_section`, through `DocQuickFuncs::export`. The public interface and the result are
  unchanged.
- **Lists use scratch stacks, as in the `@DATA` parser.** Statement blocks and lambda block bodies
  use `scratch_stmts`, function arguments use `scratch_exprs`, array literals and tuple
  constructors use `scratch_values`, and object literals use `scratch_props`. Each list parser is
  a thin wrapper that records the stack height, calls the real parser (`..._inner(base)`) and
  truncates back to the height whatever the result is. Without the truncation a failed list leaks
  entries into the list that encloses it, and the exported tree grows exponentially (the tests
  show a 66-deep array or call exhausting memory).
- `current()` returns `&'a Token`, a reference into the token slice and not into the parser, so a
  token can be held while the arena is written.
- **The `elif` chain is built once.** The owned parser built an `If` statement for every `elif`
  and then took them apart in reverse to nest them. The arena version collects the condition, body
  and position of each `elif` and builds the nested `If` nodes in reverse, which gives the same
  tree without the intermediate statements.
- **Code that inspects what it built reads a copy of the node.** Postfix handling and value
  conversion copy the node out of the arena (`*self.arena.expr(id)`, because nodes are `Copy`)
  before they write, so no borrow of the arena is held across a write. `convert_expression_to_value`
  reuses the identifier's text span and does not copy the text.
- **Interpolated strings share the arena.** A placeholder is parsed by a sub-parser over its own
  tokens. The sub-parser is handed this parser's arena for the call (`std::mem::swap`) and gives it
  back, so the id it returns names a node in the same arena. No second arena has to be imported
  afterwards.
- A call on an index access (`a[0](1)`) still wraps the index access as the instance of a
  `__call__` method call, as before.
- A switch's `miss` case is stored with `alloc_case` and its ordinary cases as one run with
  `alloc_case_list`. The arena gained `alloc_stmt_list`, `alloc_str_list`, `alloc_case` and
  `alloc_case_list` for this parser.
- The public items now carry doc comments, the module documentation describes the arena and the
  scratch stacks, and the em dashes were removed from the comments.

**Tests:** `tests/quickfuncs_parser_tests.rs` pins the parser itself. Every file in `mdix_files/`
that compiles also goes through this parser in `tests/arena_roundtrip.rs`,
`tests/arena_document.rs` and `tests/arena_document_display.rs`.

### `tests/parser_alloc_budget.rs`

**What it does:** Counts the bytes one compile of `tests/fixtures/alloc_budget.mdix` asks
the allocator for, and fails above 20 MB.

**Decisions:**
- It counts requested bytes because that figure is deterministic and wall time is not.
- The binary holds one test. The counter is process-wide, so a second test running in
  parallel would be counted too.
- The fixture is a copy of `mdix_files/advanced/FullFunctionTest.mdix` kept inside the
  crate, so the test also runs from the published package.
- The budget sits between 13.2 MB (with the cap) and 88.0 MB (without it). Both figures
  were measured by running this test.

**Tests:** `cargo test -p dixscript --test parser_alloc_budget`

### Fixes and Problems: parser reservations

- The module comment of `parser_collection_helper.rs` said pre-allocation cut allocations
  by 15 to 20 percent. The allocation count does not change with the cap (92,794 before
  and after for `FullFunctionTest`). What changes is the bytes requested, and with them
  the parse time.

### `Compiler/Core/ValueResolution/value_resolver.rs`

**What it does:** Resolves values at compile time in five phases: enum pre-resolution, the
initial data context, discovery of quickfunction calls, iterative execution of those calls
with the result written back into the AST (phase 4), and the remaining identifier
references (phase 5). The five phases are thin layers over `enum_resolution.rs`,
`data_context.rs`, `ast_walker.rs`, `write_back.rs` and `identifier_resolution.rs` and read and
rewrite the arena. Phase 4 runs each call through the interpreter, which also works on the arena:
the resolver copies the functions the interpreter can call into the arena once, before the first
call, and hands it the arena and the call's argument list.

**Decisions:**
- Phase 4 finds where every call sits in the data tree once, before its loop, as a path of
  child indices per call position. Writing a result back then costs the depth of the node.
  The path is checked against the node's position before it is used, and if an earlier
  write-back changed the tree under the index a search runs instead, so the result is the same
  as searching every time. A position that was not in the tree when the index was built is left
  alone, which is what the search would also have done. All of it is `write_back.rs`.
- Only the positions of the calls being resolved are indexed, so the index costs one small
  vector per call and not one per node.
- **The five phases run on the arena and read one data source.** `ValueResolver::with_document`
  gives them the `Document` the file was parsed into, and they then read the document's `@DATA`
  in the document's arena (phases 1, 4 and 5 rewrite it there). Without a document the resolver
  copies the owned data into a scratch arena once, when it starts, and the phases share that
  copy; this is what the language server and `ValueResolver::new` callers get. The source is a
  private `DataSource`, and whether a data section exists is decided by the tree that is read, so
  a document without `@DATA` leaves phases 2 to 5 with nothing to find even when the owned tree has
  data.
- **The owned data is exported once, at the end, and only when it has to be.** Each phase that
  changes the arena section sets one flag (`data_changed`). Before the result is built
  (`sync_owned_data`) the owned section is replaced by an export of the arena's when the flag is
  set, and also when the owned tree had no data of its own. A file with no enum expression, no call
  and no resolvable identifier in its data is neither rebuilt nor exported, and a run that changed
  nothing leaves the owned data alone. Earlier drops exported after phase 1 and after phase 4,
  because phases 4 and 5 still read the owned tree; with phase 5 on the arena nothing reads it
  until the result.
- **The document is updated too.** When any phase changed something the document's `@DATA` holds
  the section as of that phase, so afterwards it holds every result and every resolved
  identifier, and a later stage that moves to the arena finds it there. `@ENUMS` is not updated in the
  document by `with_document`: the merge of imported enums below goes to the owned tree, which is the
  one the result is built from. `with_document_product` sends it to the document instead.
- **With a document attached the results go to the document's data.** Phases 4 and 5 used to
  write into the owned tree even then (phase 4 by position). A document and an owned tree that
  disagree (the loader never makes that) now give the results to the document's data, and the
  owned data is replaced by its export only when something was written; when nothing was, the
  owned data is untouched. Three tests pin that.
- **`with_document_product` makes the document the result.** The loader's stage 7 uses it in place
  of `with_document`. The document's `@DATA` is the resolved data, as before; the imported enums the
  data referenced are merged into the document's `@ENUMS` (the same merge, into the other section);
  no owned data is exported (`sync_owned_data` returns at once); and `resolved_ast` is `None` on
  success and on failure, so no owned tree is built or cloned. It takes the document itself
  instead of being a switch next to `with_document`, so a product mode without a document cannot be
  written. The owned tree passed to the constructor is not read: the local functions are the
  document's own `@QUICKFUNCS` section, registered without a copy (see
  `register_document_functions`). The loader does not go through the public constructors but through
  the crate-private `ValueResolver::for_document`, which takes the document alone and takes the two
  table sizes the constructors derive from the sections (the function count and the number of
  `@DATA` entries) from the document, so the run is the one the constructors make with the same
  sections. A test that gives the resolver an empty owned tree shows that it reads none.
  `with_document` and `new` behave as they did, which is what the language server, the benchmarks and
  the sibling crates call. In the 37 single-change runs of the bug injection (see Fixes and Problems),
  the only change to this mode that no test can see is the one that exports the data into the owned
  tree anyway: the tree is dropped unread, so only the instruction count shows it.
- **`original_ast` is gone.** `resolve()` cloned the whole AST before it started, for the
  `original_ast` field of `ValueResolutionResult`. Nothing in the workspace read it (the
  language server, the sibling crates, the tests and the benchmark were searched), so the clone
  and the public field are removed.
- **Imported enums are merged into the owned `@ENUMS` only through the dotted value form.** A
  data value written `Types.Priority.HIGH` is checked and recorded, and the whole enum is added
  to `@ENUMS` under its qualified name (the section is created when the file has none). An enum
  access inside an expression is checked and becomes an integer but records nothing. This is how
  it always behaved and it is pinned by a test; the merge itself is unchanged.
- **Dead code removed.** `resolve_call_arguments`, `resolve_expr_to_dix` and
  `resolve_value_to_dix` (about 240 lines, private) were never called; the compiler reported
  them as unused and only they referred to each other. They are gone.
- **More removed with phase 2.** The owned `try_value_to_dix` (about 110 lines; phase 2 was its
  only caller) is replaced by the arena version, the alias pass no longer clones the whole entries
  vector to iterate it, and the conversion of an object literal no longer rebuilds its `HashMap` a
  second time on the way into `DixValue::from_object`.
- **More removed with phase 4.** The owned write-back (250 lines, nine private functions:
  `index_call_targets`, `index_entry`, `index_value`, `slot_at_path`, `replace_value_at`,
  `replace_value_in_ast_by_location`, `replace_in_entry`, `replace_in_value` and
  `value_position`) is replaced by `write_back.rs`.
- **More removed with phase 5.** The owned phase 5 (334 lines: the pass loop's walk, and
  `resolve_identifiers_in_entry` and `resolve_identifiers_in_value` with the path strings built for
  every node visited) is replaced by `identifier_resolution.rs`; the loop that keeps the context in
  step between passes and logs stays in `value_resolver.rs`.
- **Phase 4 hands the interpreter the arena.** `execute_call_raw` is now a call of
  `FunctionInterpreter::execute_data_call` with the arena the data section lives in, the call's
  argument list (`FunctionCallInfo.arguments` is an `ExprList`, not a copy of the expressions) and
  its scope. The dependency check (`has_unresolved_dependencies` and the three functions under it)
  walks those argument nodes in the arena, with the repeated "is this name unresolved" test
  written once as `name_is_unresolved`. The resolver holds the arena for write-back between calls and
  lends it to the interpreter as `&Arena` for the length of one call, so nothing is shared across
  calls but the handles.
- **Functions are registered when phase 4 has a call to run.** `register_functions` copies the
  enhanced `@QUICKFUNCS` of the owned tree, and every function of every imported namespace, into
  the arena. It runs at the start of phase 4 only when phase 3 found a call, so a run with no calls
  allocates nothing, and the interpreter is no longer built with a copy of the function list. In the
  default mode the local functions come from the owned tree and are copied into the arena; in
  product mode they are the document's `Document.quick_functions`, which the enhancer has replaced by
  the enhanced section, and nothing is copied for them. When this was first written the enhancer
  left the document's section as it parsed, which is why the default mode still reads the owned tree.
- **`convert_dix_value_to_value` and `FunctionRegistry` are gone from the public API.** Once the
  interpreter takes evaluated values, nothing in the library builds a literal from a result. The
  function lives on in the unit tests of `write_back.rs`, where it is the oracle the arena
  conversion `alloc_dix_value` is checked against. `FunctionRegistry` (in `supporting_classes.rs`)
  was only re-exported and never used.

**Tests:** `cargo test -p dixscript --test value_resolver_enums_document`,
`cargo test -p dixscript --test value_resolver_context_document`,
`cargo test -p dixscript --test value_resolver_writeback_document`,
`cargo test -p dixscript --test value_resolution_scaling`, and the whole suite.

### `Compiler/Core/ValueResolution/enum_resolution.rs`

**What it does:** Phase 1 of value resolution over the arena. `resolve_data_enums` walks a
`DocData`, checks every enum reference against the symbol table and rewrites the references
that must become integers, allocating the new nodes in the arena and replacing only the entries
that changed.

**Decisions:**
- **Rewriting is by allocation, and unchanged nodes keep their ids.** A node whose children did
  not change returns its own id, and a list of children is allocated again only from the first
  element that changed. A data section without an enum expression therefore allocates nothing,
  which a test checks by the arena's value count, expression count and byte count.
- **The walk replaces the owned walker of about 890 lines** that rebuilt every entry with the
  same shape repeated for each kind it entered. Sharing makes the rebuild decision one
  comparison of ids, and one generic list walker serves the value and the expression lists.
- **Two quirks of the owned walker are kept on purpose.** A bare enum value at a data position
  is checked and left in place (later stages need the enum), while an enum access inside an
  expression becomes an integer literal. And a nested array that held any enum reference comes
  back as a plain array, as it always did, even when the reference itself was left in place; the
  walk counts the references it sees to know this, because an unchanged element does not say it.
- **Only the expression kinds that can lead to an enum access are entered:** value wrappers,
  the three call kinds, the four binary operators, unary, conditional, parenthesized, property
  and index access. Instance method calls, casts, built-in and static function calls, lambdas,
  ranges and the rest are returned as they are, so a bad reference inside one is not reported.
- **An object entry is only walked when its value is an object literal,** as before.
- **The first bad reference ends the walk with its error and leaves the section as it was.**
  Nodes allocated before the error stay in the arena, unreferenced.
- The error messages and locations are exactly the original ones, for the two ways a value
  reference is written and the two ways an expression reference is written.

**Tests:** `cargo test -p dixscript --test value_resolver_enums_document`

### `tests/value_resolver_enums_document.rs`

**What it does:** Pins phase 1 of value resolution to the behavior of the owned walker it
replaced, and checks the properties of the new one.

**Decisions:**
- **`RECORDING` and `HAND_RECORDING` hold a fingerprint of the whole result for each input,**
  produced by running the original code (the original files were put back, the test built and run
  with the one line that attaches a document turned into a no-op) and then required of the new
  code through the document and through the owned entry point. The inputs are 13 crafted sources,
  two corpus files, and 38 hand-built data sections run against two bases, so 15 and 76 results.
- **The hand-built sections reach what the grammar cannot write.** `@DATA` has no arithmetic,
  conditional, property access, interpolation or call-argument expressions, so every expression
  kind, the kinds that are not entered, nested arrays of every depth, lists that change at the
  first, a middle and the last position, an operator that changes on one side only, tables,
  groups, object entries, wrapped values and 21 sections with a bad reference in different
  positions are built by hand.
  Each node gets a position of its own, so a rewrite that mixes positions up changes the result.
- **The error messages are asserted in full** for all nine ways a reference can be wrong, through
  both paths, and the first error in data order is the one reported.
- **Which tree is read** is tested with an owned tree and a document that disagree, in both
  directions, with a document that has no data, and with an owned tree that has none.
- **Sharing is tested by the arena's counters:** data with nothing to resolve allocates nothing,
  not even a list, and data with one change allocates the two values and one expression it
  needs and leaves the entries around it on their old ids. The resolver copies the functions it can
  call into the arena before its first call, so the first of these counts them as already there
  (`sizes_with_functions`, the same `register_functions` call on a copy of the arena).
- **A debug-log test** checks the counts and the merge message, since the counts also decide
  what happens to a nested array. The message for a missing data section is emitted at debug
  level and did not appear in either debug mode of the test's error manager, so it is not asserted.
- Sources that call a function returning an object, or a random or clock builtin, are left out of
  the recording, because their output cannot be fingerprinted. The `@CONFIG` entries, kept in a
  hash map, are sorted before fingerprinting.
- **Equality with the original is not argued from the tests alone.** The recording was made from
  the original code. Of the 11 tests that are not recording checks, the 8 that do not need a
  document were also run on the original and pass there; the 3 that need one cannot.

**Tests:** `cargo test -p dixscript --test value_resolver_enums_document`. 15 tests and one
ignored recorder (`print_recording`), all passing on Rust 1.75.

### `Compiler/Core/ValueResolution/data_context.rs`

**What it does:** Phase 2 of value resolution over the arena. It builds the data context, the
map from the path of every literal in `@DATA` (`DATA.server.port`, `DATA.items[2]`) to its runtime
value, and then resolves the aliases (`tax = base_price`) against it. `populate_entry` and
`resolve_aliases_in_entry` read one `DocDataEntry` and an `Arena`; `try_value_to_dix` converts one
literal.

**Decisions:**
- **Insertion order is the order of the data section, depth first.** The context is a hash map whose
  iteration order decides which key `lookup_by_name_or_suffix` finds first when a name matches the
  end of several paths, so the order of insertion is part of the behavior and is kept.
- **A container is in the context next to its parts, but only whole when every part converted.** An
  array with a call in it has its other elements in the context and is not there itself; an empty
  array is not inserted and an empty object is; an object is inserted after its members.
- **What converts.** The scalar literals, an enum value as the integer 0 (the enum pass has
  checked it), the template of an interpolated string as text, and a date or timestamp that does not
  parse as the time of the run. A prefixed constructor converts only for `b` (blob, empty without a
  string argument), `r` (regex, `.*` without one) and `t` (tuple, at most six elements), whatever
  the case of the prefix, and a call, an expression or an unresolved identifier does not convert.
- **Aliases resolve in up to eight passes.** A property whose value is a plain identifier is
  looked up by its exact key, then by the end of a path (`".name"`, the first match). It is skipped
  once its own path is in the context. A chain declared backwards needs one pass per link, so the
  ninth link of a chain does not resolve; a cycle and a self reference never do; with two
  properties of one name the last wins, and an alias to it follows.
- **The alias pass does not copy the data section.** The owned version cloned the whole entries
  vector to get past the borrow of the tree; the arena is only read, so there is nothing to
  clone.

**Tests:** `cargo test -p dixscript --test value_resolver_context_document`

### `Compiler/Core/ValueResolution/ast_walker.rs`

**What it does:** Phase 3 of value resolution: finds every quickfunction call in `@DATA`, with its
place (location, scope and the variables in scope), and hands each to the interpreter as a
`FunctionCallInfo`. `find_all_in(&Arena, &DocData)` is the implementation; the owned
`find_all(&DataSection)` copies the section into a scratch arena, calls it, and returns the calls
together with that arena, because their argument lists point into it.

**Decisions:**
- **Nothing is copied out of the arena.** A found call keeps its arguments as an `ExprList`, a handle
  of the nodes that are already there; the interpreter reads them where they are. Copying them out
  into owned `Expression`s, which the walk used to do for every call, cost about 3 percent more than
  cloning the owned arguments had, and the interpreter no longer takes owned expressions at all.
  The walk only reads.
- **What the walk enters is part of the contract and is pinned by tests.** In a value, a call is
  found together with the calls in its arguments; arrays and nested arrays, objects, interpolated
  strings, constructor arguments, both ends of a range and a lambda body are entered. In an
  expression, the binary operators except the bitwise ones, unary, conditional, property and index
  access, static and instance method calls, and the arguments of an imported function call are
  entered. A call inside the arguments of a call that is itself in an expression is not found, and
  neither is anything under a bitwise operator, parentheses, a cast, a built-in, static or plain
  function call, a qualified identifier or a value wrapped in an expression.
- **A name is split only for an imported namespace and one dot** (`Base.scaledValue`); an unknown
  namespace and a name with two dots stay whole, and a trailing dot gives an empty function name
  in the imported namespace.
- **Scope is reset at the start of each entry,** so an unbalanced exit inside an entry cannot reach
  the next one. That is also why the table's own `clear_scope_variables` call was redundant, and
  it was removed.
- The file had no NOTICE header, and its variant-name function matched `BitwiseOp` twice (the
  compiler's unreachable pattern warning). Both are fixed.

**Tests:** `cargo test -p dixscript --test value_resolver_context_document`

### `tests/value_resolver_context_document.rs`

**What it does:** Pins phases 2 and 3 of value resolution to the behavior of the owned versions
they replaced, and checks the properties of the new ones.

**Decisions:**
- **Four recordings, all produced by running the original code** (the original files were put back
  and the test built and run, with the one line that calls the arena finder turned into a no-op),
  then required of the new code. `RECORDING` fingerprints the whole result of the resolver,
  history of calls included, for five crafted sources and four corpus files; `HAND_RECORDING`,
  `CONTEXT_RECORDING` and `WALK_RECORDING` do the same for the result, the data context and the
  found calls of 15 hand-built data sections. The results are required through the document and
  through the owned entry point. A found call now holds its arguments as a list in an arena, so
  `WALK_RECORDING` fingerprints each call through `call_debug`, which exports the arguments out of
  the arena and prints the call exactly as its derived `Debug` did before; the table did not change.
- **The hand-built sections reach what the grammar cannot write:** every value kind the context
  converts, constructors, containers, tables and groups, alias chains past the pass limit, and
  every expression kind the call finder enters or does not, with the quickfunctions they call
  defined in the base.
- **The data context is read from the verbose log,** which prints every path and value sorted.
  Objects print their entries in hash-map order, so they are sorted before fingerprinting, and the
  value of a date or timestamp that did not parse is replaced by a marker, since it is the time of
  the run.
- **The rules are asserted outright as well:** what converts and what does not, how aliases resolve
  and stop (in tables, groups, by full key, by the end of a path against decoys that only end the
  same way), which expressions the finder enters and which it does not, how names split, the
  locations in tables, groups, arrays and objects, and what the log says about each pass and each
  count.
- **Which tree is read** is tested with an owned tree and a document that disagree, with a document
  that has no data, and with an owned tree that has none. The owned `find_all` is compared with the
  arena `find_all_in` for every case, and phases 2 and 3 are shown to allocate nothing in the
  document's arena (the nodes a run adds are the write-back of phase 4, counted exactly, on top of
  the functions the resolver copies in, which `sizes_with_functions` counts).
- Of the 16 tests that are not recording checks, 14 were also run on the original and pass there;
  the two that need the arena finder or a document to be read in phases 2 and 3 cannot. The one that
  counts allocations now needs the interpreter's `register_functions` as well.

**Tests:** `cargo test -p dixscript --test value_resolver_context_document`. 23 tests and three
ignored helpers (`print_recording`, `print_contexts`, `print_logs`), all passing on Rust 1.75.

### `Compiler/Core/ValueResolution/supporting_classes.rs`

**What it does:** The data types the resolver, the call finder and the interpreter share:
`ValueResolutionResult` (verdict, the resolved tree, the number of calls resolved, errors, log
statements, duration and the history of every attempt), `FunctionCallInfo` (one found call: its
name, optional namespace, arguments, location, scope, entry path and position), `ResolutionRecord` (one entry of the history),
`ScopeTracker` (the path and variables of the entry being walked) and the two error types
`ExecutionError` and `FunctionExecutionError`.

**Decisions:**
- **`ValueResolutionResult` has no `original_ast`.** The field held a clone of the whole AST taken
  before resolution; nothing in the workspace read it, so it and the clone are gone (a public field,
  so listed under Removed for 2.0.0).
- **`ValueResolutionResult.resolved_ast` can be `None` on success.** `ValueResolver::with_document_product`
  puts the result in the document and returns no owned tree, on success and on failure. The field was
  already an `Option` (it is `None` on failure of the default mode), so no type changes.
- **`FunctionCallInfo.arguments` is an `ExprList`.** It was a `Vec<Expression>` copied out of the
  arena for each call found; it is now the handle of the argument nodes in the arena the call was
  found in, so a `FunctionCallInfo` is only meaningful together with that arena (a public field, so
  listed under Changed for 2.0.0).
- **`FunctionRegistry` is removed.** It was a map of function definitions that nothing built or
  read: the module only re-exported it, and the interpreter keeps its own table. It is listed
  under Removed for 2.0.0. `FunctionExecutionError` is now unused as well, and is left because it
  is public and in the same file as `ExecutionError`; it is a candidate for removal.
- `ResolutionRecord` has no `arguments` field any more. It held the `Debug` text of each argument
  expression, built for every call attempt even with debug off; nothing in the workspace read it
  (`Display` does not print it). Removed for 2.0.0, see the last subsection of this document.

**Tests:** exercised through `cargo test -p dixscript --test value_resolver_writeback_document`
and the other resolver tests.

### `Compiler/Core/ValueResolution/mod.rs`

**What it does:** Declares the value resolution modules and re-exports their public types. The
module table in its documentation lists the five phases and which module runs each:
`enum_resolution`, `data_context`, `write_back` and `identifier_resolution` are `pub(crate)` and
reached through `ValueResolver`.

**Decisions:**
- `write_back` and `identifier_resolution` are `pub(crate)`: their functions take the arena and the
  data section of a `Document`, which are public types, but neither is an entry point of its own.
  The unit tests of `write_back` live in the file for that reason.
- The phase table names the module that does each phase's walk: `enum_resolution` and `data_context`
  for phases 1 and 2, which it still named `value_resolver` after those moved.

**Tests:** the whole suite.

### `Compiler/Core/ValueResolution/identifier_resolution.rs`

**What it does:** One pass of phase 5 over the data section in the arena. An identifier whose text
is a key of the data context (a full path such as `DATA.x`) is replaced by the value stored under
that key; `resolve_pass` returns how many identifiers it resolved and how many it left, and fills
a list with the path and value of each one resolved. The caller (`resolve_remaining_identifiers`
in `value_resolver.rs`) adds that list to the context after the pass and repeats until a pass
resolves nothing, so a chain of identifiers resolves one link per pass.

**Decisions:**
- **It rewrites by allocation, like `enum_resolution.rs`.** A value that holds no resolved identifier
  is the same id afterwards; an array, object or constructor that holds one is a new node over a new
  list that shares the elements that did not change; a table property and an entry are replaced in
  place. A nested array that holds a resolved identifier comes back as a plain array, as it always
  did (pinned by `p_ids`).
- **Every identifier of a pass sees the same context.** The paths of the identifiers a pass resolved
  go into the context after the pass, in the order they were met, and the last insert of a path wins.
- **The path is built only when an identifier resolves,** not for every node visited as the owned
  walk did. The walk keeps the segments of the entry's own path and a stack of steps (`[i]`, `.key`,
  `.__argN`), and renders them with `PathBuilder::build` at the moment of a hit, so the strings are
  the ones the owned code made: `DATA.t.k`, `DATA.rows[1]`, `DATA.o.deep.a[0]`, `DATA.c.__arg0`,
  `DATA.ca[0].__arg0`. The path of a table property is the table's segments and the property's name.
  The strings are what the next pass looks identifiers up by, so `p_paths` has a reader for each form
  that resolves only if the path was exact.
- **The number of passes is the old one.** At most `max(8, min(64, entries * 6 / 4))`, and the
  phase stops at the first pass that resolves nothing; a chain of 120 identifiers is cut off at 64.
  The log lines of each pass are unchanged and pinned for six cases.

**Tests:** `cargo test -p dixscript --test value_resolver_writeback_document`.

### `Compiler/Core/ValueResolution/write_back.rs`

**What it does:** Writes the result of a resolved call into the data section in the arena
(phase 4). `index_call_targets` finds, once, the path to the first node at each call position;
`replace_value_at` follows that path, allocates the result and a copy of every array, nested array,
object and constructor on the way down, and points the entry at the copy; `alloc_dix_value`
turns a runtime value into the AST node it is written as. Everything off the path is shared with
the old tree, which the arena's append-only rule needs and which keeps a write-back to the cost of
the depth of the node. Table properties and the entry itself are replaced in place, as they are
not shared nodes.

**Decisions:**
- **It does what the owned write-back did, quirks included,** because the result of every file
  has to be the same. Positions are not unique: a node can share its position with a call inside
  it or with a node in another entry. The first node in depth first order, parent before children,
  takes the result; a replacement keeps the position it replaced, so a second call with the same
  position writes over the first one's result; a call whose position no value has is not written.
  `w_dup_array_call`, `w_dup_calls`, `w_dup_earlier` and `w_expr` in the test pin each of these.
- **The path is checked, not trusted.** After an earlier replacement the path can lead nowhere
  (the container was replaced by a scalar) or to a node with another position (it was replaced by
  an array whose elements carry the call's position). Both cases search the tree for the first
  node with the position, which is also what the owned code did, and a search that finds nothing
  writes nothing. The stale and the fallback cases are `w_dup_stale_slot` and
  `w_dup_fallback_everywhere` in the test.
- **A rewritten container keeps its kind.** A nested array keeps its level, an object its
  properties' keys, a constructor its prefix, and each copy its own position.
- **Nothing is allocated for a write that finds no node,** and the function returns whether the
  tree changed, which is what decides whether the owned data is exported afterwards.
- **A runtime value becomes a node at the call's position, all of it.** Scalars become their
  literal, a blob and a regex become `b:(...)` and `r:(...)`, a tuple becomes a `t:(...)`
  constructor, an array stays an array, an object becomes an object literal with its properties in
  the order the runtime map yields them, and a type with no literal form becomes a string.
  The owned conversion the resolver used to build argument literals with (`convert_dix_value_to_value`,
  now a private function of the unit tests in the file) is the oracle the unit test checks it
  against for every kind of value.
- **Four unit tests live in the file** because the module is `pub(crate)`: the path to a node in
  every kind of place (table, group, object property entry, array, nested array, object,
  constructor) with the index, the slot and the search agreeing; paths and positions that lead
  nowhere; a stale path; and the conversion against the owned one.

**Tests:** `cargo test -p dixscript --lib write_back` and
`cargo test -p dixscript --test value_resolver_writeback_document`.

### `tests/value_resolver_writeback_document.rs`

**What it does:** Pins phase 4 over the arena against the owned write-back it replaced, and checks
the new way a result is written.

**Decisions:**
- **Two tables produced by running the original code** (the original files put back, the test
  built and run twice with the ignored `print_recording` and `print_shapes`, the two runs identical),
  then required of the new code, through the document and through the owned entry point.
  `RECORDING` fingerprints the whole outcome (verdict, errors, resolved tree, history of calls) of
  fourteen crafted sources (`w11_lambdas`, `w12_crossing`, `w13_edges` and `w14_failures` are the last four) and 31 hand-built data sections; `SHAPES` lists the resolved data of every
  hand-built section value by value, so a failure names the value.
- **The hand-built sections reach what the grammar cannot:** a result in every kind of place and
  at depth, nested arrays and their levels, all 16 kinds of result a function can return (null
  included), nodes that share a position with a call, a path made stale by an array result, the
  fallback search in seven kinds of place, a call inside an expression, a failed call and a cycle,
  and phase 5's identifiers in every position, including `p_paths`, where a reader of each form of
  path (`DATA.o.deep.a[0]`, `DATA.c.__arg0`, `DATA.t2.b`, `DATA.rows[0]` and the rest) resolves only
  if the path of the identifier before it was built exactly, and `p_types`, where every kind of
  value is substituted for an identifier.
- **The new behaviour is tested through the arena:** a replacement copies the path and shares
  everything else (the ids of untouched values are unchanged, and exactly five nodes are added for
  three results and the two arrays on the way to one of them), a call with no node allocates
  nothing, and the document's data holds the result afterwards. Before the first call the resolver
  copies the functions the interpreter can call into the arena, so the tests that count nodes take
  that growth out: `sizes_with_functions` measures it on a copy of the arena with the same
  `register_functions` call, and the counts above are what the write-back adds on top of it.
- **`w12_crossing` pins what a value does when it crosses a call.** Each of seventeen functions builds
  one value of one type in its body and hands it to `pass`, and nine further entries hand a
  literal straight from `@DATA` to `pass` (a tuple, a date, a hex colour, a blob, a regex, a nested
  array, a float, a long and a timestamp). The seventeen types are: int, long, float, double, string, bool, hex,
  blob, regex, array, tuple, nested arrays and tuples, an object, an object holding a tuple, a date,
  a timestamp and null. A tuple from `@DATA` stays a tuple and one passed between quickfunctions
  comes out as an array; a regex literal inside a body is a placeholder and one from `@DATA` is not.
  The recording (38 entries now) was produced by the code before the interpreter moved to the arena,
  twice with identical output, and the 37 entries that were there did not change.
- **`w13_edges` and `w14_failures` were added when bug injection into the port showed what the
  recordings could not see.** `w13_edges` has ten function definitions and nine entries: an object
  of several properties built in a body, passed to another function and read back (properties are
  read as scalars, because the order of an object's properties is not fixed and a fingerprint of
  the object would change from run to run), a tuple of eight items from a body and from `@DATA`, a
  lambda held in an array and in an object property, a method called through a chain of properties,
  an object literal passed from `@DATA`, and a function defined twice (the first definition runs).
  `w14_failures` calls a lambda with fewer arguments than it has parameters, next to a call that
  works; it is the one source that records `false`.
- **Five more hand-built sections, `w_dep_prop`, `w_dep_cond`, `w_dep_index`, `w_dep_nested` and
  `w_dep_object`, put a call before the call it depends on,** with the dependency inside a property
  access, a conditional, an index, a nested call and an object literal. They are last in the list on
  purpose: the sections take their positions from a counter, so a new section placed earlier would
  have changed the recorded fingerprints of every section after it (it did, when it was tried, and
  the 38 earlier entries came back identical once the new ones moved to the end).
- **Three tests call the interpreter itself,** for what a script cannot reach. The resolver checks
  that a function exists before it runs a call, so the messages of `execute_data_call` for a
  function or namespace that is not there are tested directly. The parser and the enhancer leave
  only some qualified names in a body, so functions built by hand run the run-time fallback for the
  rest (a property walk, a method on a variable, a method at the end of a chain, a static builtin, a
  call by name, and two failures). A tuple of eight items is bound from `@DATA` as a tuple cut to six
  and in a body as an array of eight. The expectations of these three are written from what the
  builtins do, not recorded from the original code, which has no such entry points.
- **Three tests give the resolver an owned tree and a document that disagree,** to show that a run
  that writes nothing leaves the owned data alone (two, which also pass on the original) and that
  phase 5 reads the document (one, which does not).
- **Phase 5 is pinned beyond the data:** the log of each pass for six cases, and a chain of 120
  identifiers that is cut off at the 64th pass (64 resolved, 56 left, 65 log lines), both produced
  by the original. A resolved identifier is shown to copy its path and share the rest (six nodes
  added for the call's result, three resolved identifiers and two arrays), and a run that resolves
  nothing is shown to allocate nothing.
- The tables were produced by the original code. The tests that count nodes call the interpreter's
  `register_functions`, so the file as it is now only builds against the interpreter on the arena;
  the recording, the shapes and the phase 5 log are what carry the original behaviour forward.

**Tests:** `cargo test -p dixscript --test value_resolver_writeback_document`. Sixteen tests and
three ignored helpers (`print_recording`, `print_shapes`, `print_phase_five`), all passing on
Rust 1.75.

### `Compiler/Core/ValueResolution/function_interpreter.rs`

**What it does:** Runs the body of a quickfunction at compile time, for `ValueResolver` phase 4. It
is one tree-walker over the arena AST, 58 functions in about 3,000 lines: `execute` binds the
parameters and runs the statements of the body, `execute_statement` and its helpers handle the nine
statement kinds, `evaluate_expression` (the largest function) the expression kinds, and further
functions make builtin calls, imported calls, instance method calls and lambda calls. The entry
points are `register_functions` (copy the functions it can call into the arena, once),
`execute_data_call` (run a call found in `@DATA`) and `execute`. Errors are typed `InterpreterError`
variants, and recursion has a depth limit. It owns no syntax tree: every function takes the arena as
a parameter, and function bodies, lambdas and call arguments are ids of nodes in it.

**Decisions:**
- **The arena is read-only and passed into every call.** The interpreter does not store it, so the
  resolver can hold `&mut Arena` for write-back between calls and lend `&Arena` for the length of
  one. A call is a self-contained unit over an immutable arena; the interpreter itself is still not
  `Send` (see below), which is what a parallel execution would first have to change.
- **Functions are copied into the arena once, not per call.** The interpreter used to take a deep
  copy of the function's owned tree for every call (`QuickFunction::clone` and the drop of the copy
  were 3.9 percent of a run on the largest corpus file, whose 2,596 calls are all calls of imported
  functions). `register_functions` now copies the local functions and the functions of every
  imported namespace into the arena once, as `Rc<DocQuickFunction>` entries, and a call takes a
  pointer. Local functions are looked up by name with the first definition winning, as the linear
  search did. Imported functions are kept per namespace, keyed by the namespace's address in the
  symbol table, which is borrowed for the interpreter's whole life and never changed; only
  top-level namespaces are ever called into (the lookup of a namespace from inside a body
  ignores the current namespace's own imports, which are used for enums only), so those are the
  only ones registered.
- **Local functions that are already in the arena are registered as they are.**
  `register_document_functions` takes the document's own `DocQuickFunction`s and puts a clone of each
  (ids, lists and the name) in the registry, so the copy `register_functions` makes of an owned
  function is not made. The first function of a name wins, as there, and the functions of the
  imported namespaces are registered by the same routine. Semantic analysis refuses two functions
  of one name, so a test reaches that rule through the lenient stages.
- **Arguments are bound from values, not from literal nodes.** `execute` takes the already
  evaluated arguments (`CallArgs`: the values, how to convert them, the call's position). Each
  argument used to be turned into a literal node and evaluated again in the callee, which is not
  the identity for every type; `round_trip` does the same conversion per value without building the
  nodes. The two call paths used different conversions and both are kept (`Wrap::Data` for a call
  from `@DATA`: a tuple stays a tuple, cut to six items; `Wrap::Body` for a call inside a body: a
  tuple becomes an array), and so are the failures: a blob or a regex is rebuilt from its text and
  can fail, a date and a timestamp are parsed again, and an object is rebuilt in a new map.
  `w12_crossing` records all of it.
- **A lambda value is a string key.** Creating a lambda stores its definition (`LambdaAst`: the
  parameter names, the body expression and the statements of a block body as arena handles, and
  the captured variables) in `lambda_registry` under a key `__lam_N` from a counter, and the value
  that flows through the script is that key as a string. Calling or passing it looks the key up. So
  a lambda is never held inside a runtime value, only a key is, and the registry belongs to the
  interpreter. Creating a lambda copies no tree; it stores three handles and the captured variables.
- **Registry entries are shared (`Rc<LambdaAst>`).** Every invocation, every argument that is a
  lambda and every `let g = f` takes a pointer to the entry. An entry is never changed after it is
  inserted, so sharing cannot be seen from a script.
- **Nothing needs `unsafe` any more.** The imported-call path cast a namespace reference through a
  raw pointer to get past the borrow of `self`; the lookup returns a reference that lives as long
  as the symbol table, so no cast was needed and it is gone.
- **Small costs taken out of the hot path, none visible to a script.** A value is converted to text
  to look for a lambda key (`__lam_`) only when it can be one: numbers, booleans and null are
  skipped. A call's scope is created with room for its parameters and the statements of its body, so
  it does not grow from empty. An object literal is built directly in the map the value holds,
  where it was built in a second map and copied over.
- **A method call on a bare name no longer builds a node.** The qualified-identifier fallback used
  to wrap the first name in a temporary identifier expression to call the instance-method code;
  it now passes an `InstanceSource` (an expression id, or a name and a position).
- **The interpreter is not `Send`.** It holds the data context as an `Rc<RefCell<..>>` shared with the
  resolver, so it cannot cross a thread today; the shared registry entries add nothing to that.

**Tests:** `cargo test -p dixscript --test value_resolver_writeback_document` (the source
`w11_lambdas` has fourteen calls that use plain, typed, block-bodied, passed, returned, closed-over,
nested and repeated lambdas, and `w12_crossing` records every type crossing a call; both recordings
were made before the port), `cargo test -p dixscript --test value_resolver_context_document`, and
the whole suite. The corpus and the crafted and hand-built inputs were also run through the code
before and after the port in four modes (see the last subsection).

### `Compiler/Core/ValueResolution/execution_context.rs`

**What it does:** The scoped variable environment of one call: a stack of scopes (a map from name to
`DixValue` each), the function's name for error messages and an optional parent context.
`define_variable` adds to the innermost scope and refuses a name it already holds there,
`set_variable` and `get_variable` look outwards through the scopes and then in the parent, and
`enter_scope` and `exit_scope` bracket a block. It holds no syntax tree.

**Decisions:**
- **`with_capacity` sizes the root scope.** A call knows how many parameters it binds and how many
  statements its body has, and the interpreter creates the context with room for them
  (`ExecutionContext::with_capacity`), so the map is not grown, and rehashed, from empty as the
  variables arrive. `new` is `with_capacity(.., 0)`, which does not allocate. In the largest corpus
  file `bind_parameters`, which is mostly `define_variable`, went from 64.3M to 49.3M instructions
  for its 2,596 calls (debug build, callgrind). The definitions themselves, two hashes and a
  `String` each, are still the largest single cost left in a call (47.7M in all, from parameters and
  from `let` statements).
- The type is otherwise unchanged by the move of the interpreter to the arena: it was already free of
  syntax trees, and it is the reason the interpreter is not `Send` (the parent is an
  `Rc<RefCell<..>>`).

**Tests:** exercised through the resolver tests and the whole suite.

### `Runtime/array_homogenizer.rs`

**What it does:** The stage 8 pass. When every element of an array is a numeric literal but they
do not share a rank (`Integer < Long < Float < Double`, with `ScientificNotation` at the top rank
beside `Double`), it promotes the lower elements to the highest rank present. Arrays with any
non-numeric element, arrays whose elements already share a rank, and the elements of a tuple
relative to each other are left alone; the elements of a tuple are still searched for arrays.

**Decisions:**
- **One walk, over the arena.** `homogenize_document_data(&mut Arena, &mut DocData) -> bool` holds the
  walk. `homogenize_document(&mut Document) -> bool` runs it over a document's own data, which is what
  the loader does, and `homogenize_data_section(&mut DixScript)` keeps the owned entry point: it copies
  the section into a scratch arena, runs the walk and exports it back only when something changed.
- **It rewrites by allocation.** A node whose children did not change keeps its id, a list is copied
  from its first changed element, and the return value says whether anything changed. A pass over a
  section with nothing to promote allocates nothing (a test counts the arena's values before and
  after), and a pass that promotes one array allocates the promoted element and the new array node.
  Replaced nodes stay in the arena, unreferenced.
- **Same semantics as the owned walk.** A simple property, each property of a table and an object
  property are walked as values; a group array's items are walked and then promoted as siblings, like
  the elements of an array; an array or nested array recurses into each element first and then promotes
  its elements (a nested array keeps its variant and its level); an object recurses into its property
  values; a tuple recurses into its arguments only; a range recurses into both ends. The ranks and the
  promotions (`Integer`, `Long` or `Float` to `Double`; `Integer` or `Long` to `Float`, through `f32`;
  `Integer` to `Long`) are the original's, and a scientific-notation literal is never converted.
- **Two redundancies of the first port were removed.** The early return for an array of fewer than two
  elements cannot matter (such an array always has one rank), and the rank of the elements is the
  same before and after recursion (recursion only replaces elements that hold other values, which have
  no rank), so the rank is read from the original list.
- **The arena walk costs more instructions than the owned walk in a debug build.** On the largest
  corpus file the owned `homogenize_data_section` took 1.86M instructions and `homogenize_document`
  takes 6.87M: the walk reaches every property of every object in the data, and each costs two calls
  of the arena accessors (`Arena::prop_list` and `Arena::value`), which a debug build does not
  inline. A change that read a
  leaf without copying it, and one that copied a property only after something changed, did not
  move the count and were reverted. Release builds were not measured.

**Tests:** the eight unit tests of the owned entry point, unchanged, and four new ones in the same file
(`arena_tests`). The original owned implementation is kept in the file, under `#[cfg(test)]`, as
the oracle. One test runs it and both new entry points on every flat array of up to four literals
over eight kinds (the five numeric ones, a string, a boolean and null; the integer and the long are
values that do not survive a trip through `f32`), in five containers each (4,681 inputs, of which the
original changes 738), and one on 4,000 random trees of arrays, nested arrays, objects, tuples and
ranges (the original changes 891; the generator is a fixed-seed xorshift). Every node has its own
position, so a promotion that loses or reuses a position is a difference. A third test checks the
changed flag, that an untouched entry keeps its node, and the exact number of nodes a promotion
allocates. A fourth checks that the owned entry point leaves a section with nothing to promote
exactly as it was. The `homogenize_document` doctest shows that a second run on a loader's document
changes nothing.

### `Runtime/mod.rs`

**What it does:** Declares the runtime modules and re-exports their public items. Its documentation
shows loading, reading, struct deserialization and serialization and schema validation.

**Decisions:**
- `homogenize_document` and `homogenize_document_data` are re-exported beside
  `homogenize_data_section`.
- The file had no NOTICE; it has one now and this section.

**Tests:** the whole suite.

### `tests/loader_document.rs`

**What it does:** Checks that the loader returns the arena `Document` as the product of the compile
pipeline, that the owned entry points return what the stages produced before the document was the
product, and that the resolver in product mode leaves in the document what a default run puts in its
owned result.

**Decisions:**
- **The reference is the old stage sequence, written out in the test.** `legacy_compile` is the loader's
  stages as they were: parse and analyze, the owned enhancer output through the resolver with
  `with_document`, the owned homogenizer and `validate_resolved`, holding the enum registry lock the
  way the loader does. It shares code with the new path (the resolver, the homogenizer walk), so it is
  the check of the new wiring and not an independent proof; the independent proof is the corpus run
  of the unchanged binary against the changed one (see Fixes and Problems). The comparison drops the
  `created` config entry and sorts the config entries, the only parts of a result that differ between
  two runs of one input.
- **21 crafted sources**, 12 that compile and 9 that fail, through four entry points each (path and
  string, owned and document). They cover plain data (stage 7 skipped), local enums, imported enums
  and imported functions, calls, arrays that a function computes, a schema a computed value satisfies
  and one it violates, a file with functions and no data, and one source for each stage that can fail
  (parse, semantic analysis, value resolution, schema). An `ignored` helper (`print_outcomes`) prints
  what each source does.
- **Two expectations in the first draft were wrong, and the code was right.** A literal array of
  mixed numeric types is rejected by semantic analysis, so literal arrays cannot reach stage 8
  (`m09_mixed_literal_array`); and `@DATA(= = =)` compiles, because the data parser recovers, so the
  parse-stage failure uses `@DLM` with `features -> "basic"`, which the corpus also has.
- **Product mode is compared on the resolver's own result.** For every source that reaches the resolver, a
  default run and a product run are made from separately prepared documents, and the product
  run's document export must equal the default run's tree, with the same errors and the same number
  of calls and no owned tree. A second test uses the lenient stages (the strategy `Continue`, as
  the enum tests do) so that sources the loader stops at in semantic analysis reach the resolver,
  whose first phase fails; the product run returns no tree there too.
- **The document is the enhanced one.** A compiled document's `@QUICKFUNCS` differs from the parsed
  section and equals the section of the owned enhancer output.
- **The product run is given an empty owned tree.** It must still give the default run's result, which
  shows that product mode reads the functions from the document. One test calls the first of two
  functions of one name through the lenient stages, because the loader refuses the source.
- **The analyzer guard** (see the analyzer's section) compares an analysis with the document's export
  to one with an empty tree, on the crafted sources and on 78 corpus files.

**Tests:** `cargo test -p dixscript --test loader_document`. 10 tests and 1 ignored helper, all
passing on Rust 1.75.

### `Compiler/Core/BinarySerialization/binary_packer.rs`

**What it does:** Packs a tree into the binary format: a header, the sections the format stores
(`@CONFIG`, `@ENUMS`, `@DATA` and `@SECURITY`, in that order), an offset table and a SHA-256
footer. The sections are encoded in parallel with rayon when two or more are present, and one
after the other on wasm32, without the `rayon-support` feature and when the log is verbose.

**Decisions:**
- **Two entry points over one private `Source`.** `pack(&DixScript)` and `pack_document(&Document)`
  both call `pack_source`, which reads a `Source`, an owned tree or a document. Only `@DATA` and
  `@SECURITY` differ between the two, because `@CONFIG` and `@ENUMS` are the same owned types in
  both; those two sections go through `write_section` for the owned tree and
  `write_document_section` for the document. A `Document` is `Sync`, so the section tasks share the
  one reference.
- **The owned entry point does not go through the arena.** Routing `pack(&DixScript)` through a
  temporary `Document` was built first and measured: the import of the data section alone is 19.7M
  instructions on `elements_database.mdix`, and compile, pack and unpack came out 27.5M (1.6
  percent) slower. A conversion is kept only where the count drops, so the owned path keeps the
  owned writers and the document path is the one the loader uses.
- **Only the four stored sections are read.** `@IMPORTS`, `@DLM`, `@QUICKFUNCS`, `@RAW` and
  `@SCHEMA` have no encoding in the format, in either entry point.

### `Compiler/Core/BinarySerialization/binary_unpacker.rs`

**What it does:** Reads a packed file: size and checksum checks, the header, the offset table, the
section decoding (in parallel when two or more sections are decodable and the log is not
verbose, on a target with rayon), and the assembly of the sections into a tree.

**Decisions:**
- **`unpack` and `unpack_document` share everything up to the assembly.** `decode_file` runs the
  checks and the decoding for a `Target`, `Owned` or `Document`, and returns the decoded sections
  and the number of offset table entries; `assemble_ast` and `assemble_document` build the result.
  `record_totals` then sets the byte and section totals from the table, as the single original
  function did, which is why the per-section increments in both assemblies do not show in the
  statistics.
- **Each arena section is decoded into an arena of its own.** The sections are decoded in
  parallel, so `@DATA` and `@SECURITY` cannot share one arena while they are built. In
  `assemble_document` the first of them becomes the document's arena and every later one is
  appended with `Arena::append`, and its section is shifted by the offsets the append returns
  (`DocData::shifted`, `DocSecurity::shifted`), the same mechanism the section parsers use.
- **A section that fails without ending the run is left out, as before.** Both assemblies skip a
  section whose decoding returned an error that did not reach the termination threshold, so the
  result can succeed without that section. This is the original behaviour and the document path
  reproduces it.
- **The result is `BinaryDocumentResult`,** with the fields of `BinaryDeserializationResult` and a
  `document` in place of the `ast`.
- **The header is validated before anything else is read.** `decode_file`, which both unpack paths
  share, calls `BinaryHeader::validate` right after it reads the header and returns its text as a
  corrupted header error: a wrong magic number, a version other than 1.0.0, a section count outside
  0 to 10 and an offset table position inside the header are refused.
- **The offset table is checked entry by entry.** `read_offset_table` refuses an entry whose offset
  or length is negative, or whose end (offset plus length, as an `i64`) is past the data, with
  `Offset entry N lies outside the data`. It also checks the section count before it reserves
  anything (a negative count is an error and any other reserves at most 1,024 offsets); since the
  header is validated first, that check is a second layer that no file reaches.

### `Compiler/Core/BinarySerialization/value_encoder.rs`

**What it does:** Encodes one value: a type tag and a payload per type, with the nesting depth, the
array length, the object property count and the string length checked against the format's limits.

**Decisions:**
- **`encode_node` is `encode_value` for a node in an `Arena`.** It writes the same bytes, records
  the same statistics, logs the same warning for an enum that is not in the file's own `@ENUMS`, and
  fails with the same messages. The one thing it does that the owned encoder does not need is to
  print the offending node: the message for an unsupported value prints it with `{:?}`, and
  `ValueRef`'s `Debug` prints exactly what the owned `Value` prints.
- **The tail of the blob and the regex encoders is shared.** `encode_blob_data` and
  `encode_regex_pattern` take the string, so the argument check is the only part that exists once
  per entry point. The owned `encode_value` and its public signature are unchanged.

### `Compiler/Core/BinarySerialization/value_decoder.rs`

**What it does:** Decodes one value from a stream: a type tag, then the payload, with the same
limits checked as on the way in.

**Decisions:**
- **`decode_node` is `decode_value` building nodes in an `Arena`.** It returns the id of the value
  it read and leaves the earlier ids of the arena valid. Containers collect their children's ids
  and allocate the list after the children, so the parent is allocated last.
- **Everything that turns bytes into text exists once.** `read_text`, `read_regex_pattern`,
  `read_date_text`, `read_timestamp_text` and `read_hex_text` are used by both entry points, so the
  two cannot disagree about what a string, a date or a colour is. The owned decoder was changed to
  call them; its behaviour and its signature are unchanged.
- **An object key's length is checked before it sizes a buffer.** Both entry points pass it to
  `checked_length` (a negative length is an error) and read the key with `read_exact_vec`, which
  reserves at most 4,096 bytes up front and grows with the bytes that arrive. No upper limit was
  added to keys; the counts of arrays and objects and the lengths of strings are checked against
  their limits first, as before. See the entry on lengths in a binary file below.

### `Compiler/Core/BinarySerialization/binary_serialization_result.rs`

**What it does:** The result types of packing and unpacking, with their statistics, and their
`Display`.

**Decisions:**
- **`BinaryDocumentResult` is a new type beside `BinaryDeserializationResult`,** not a field added to
  it. Adding a `document` field to the existing struct would have changed a public struct; the new
  type leaves it alone.

### `Compiler/Core/BinarySerialization/binary_serialization_context.rs`

**What it does:** The state the packer, the unpacker, the section readers and writers and the value
encoder and decoder share while they work: the error manager, the debug flags, the scope stack, the
nesting depth and the statistics, and the checks that keep a value inside the format's limits.

**Decisions:**
- **A count read from a file never sizes an allocation.** `checked_capacity(count, what)`, crate
  private, turns a count read as an `i32` into the number of elements to reserve room for. A negative
  count is an error (`Invalid enum field count: -1 at Root`); any other count reserves at most
  `MAX_PREALLOCATED_ELEMENTS` (1,024) elements, and the vector grows by pushes as elements are read.
  A count the data cannot back ends in a read error at the first missing element, as it did before.
  The limits the value decoder checks (`validate_array_length` and the others) are unchanged, and
  the new check adds no upper limit of its own, so a file that read before reads the same.
- **A length read from a file never sizes a buffer either.** `checked_length(length, what)`, crate
  private, turns a length read as an `i32` into the number of bytes to read and rejects a negative
  one (`Invalid name length: -1 at Root`). `read_exact_vec(reader, length)` reads the bytes: up to
  `MAX_PREALLOCATED_BYTES` (4,096) it allocates the final size, as `read_exact` into a zeroed vector
  did, and beyond that it fills a buffer that grows with the bytes that arrive, so the memory used is
  bounded by the data that is present and not by what the file claims. Too few bytes is the same
  `UnexpectedEof` error with the same text (`failed to fill whole buffer`) as before. The two
  helpers and `checked_capacity` have unit tests in this file.

### `Compiler/Core/BinarySerialization/mod.rs`

**What it does:** The module's declarations and re-exports.

**Decisions:**
- **`BinaryDocumentResult` is re-exported next to the other two result types.**

### `Compiler/Core/BinarySerialization/SectionWriters/data_section_writer.rs`

**What it does:** Writes the `@DATA` section: the section id, a length that is patched when the
entries are written, the entry count, and the entries (simple properties, table properties, group
arrays and object properties).

**Decisions:**
- **`write_framed` is the frame both entry points use.** `write_section` (owned) and
  `write_document_section` (arena) differ only in how they write the entries, so the id, the length
  back-patch, the count, the log lines and the statistics exist once. The termination check after
  each entry is `fail_if_terminating`.
- **The document entries are written by `write_doc_*` functions** that read a `DocDataEntry` and an
  `Arena` and call `ValueEncoder::encode_node`. The check that an object property holds an object
  reads the node's kind, and its message prints the node with `{:?}` as the owned one does.

### `Compiler/Core/BinarySerialization/SectionWriters/security_section_writer.rs`

**What it does:** Writes the `@SECURITY` section: blocks of key and value fields, framed like the
data section.

**Decisions:**
- **The frame is shared the same way** (`write_framed`, `fail_if_terminating`), and
  `write_document_section` writes `DocSecurityEntry` fields through `encode_node`.

### `Compiler/Core/BinarySerialization/SectionReaders/config_section_reader.rs`

**What it does:** Reads the `@CONFIG` section back into config entries.

**Decisions:**
- **The entry count is checked before it reserves anything:** a negative count is an error and a
  larger one reserves at most 1,024 entries (`checked_capacity` in the context).
- **The key length is checked the same way:** a negative length is an error and the key is read with
  `read_exact_vec`, so a length the data cannot back is a read error and not an allocation.

### `Compiler/Core/BinarySerialization/SectionReaders/enums_section_reader.rs`

**What it does:** Reads the `@ENUMS` section back into declarations and fields.

**Decisions:**
- **Both counts are checked before they reserve anything:** the enum count and the field count of
  each enum go through `checked_capacity`. A name length of zero in a real file makes the next four
  bytes of the name the field count, which is how this reader used to abort the process.
- **Names are read with `checked_length` and `read_exact_vec`,** so a negative length is an error and
  a length the data cannot back is a read error and not an allocation.

### `Compiler/Core/BinarySerialization/SectionReaders/data_section_reader.rs`

**What it does:** Reads the `@DATA` section back into entries.

**Decisions:**
- **`read_entries` is the frame both entry points use,** taking a closure that reads one entry:
  the section id check, the length, the entry count, the termination check after each entry.
  `read_entry_type` reads and validates the entry type byte for both.
- **`read_document_section` returns a `DocData` and appends the nodes to the arena it is given.**
  The table path is split and its empty segments are dropped exactly as in the owned reader, and the
  object-property check reads the decoded node's kind.
- **The entry count is checked before it reserves anything.** A negative count is an error, and a
  larger one reserves at most 1,024 entries (`checked_capacity`); the table property and group array
  counts below it are checked the same way, in both readers.

### `Compiler/Core/BinarySerialization/SectionReaders/security_section_reader.rs`

**What it does:** Reads the `@SECURITY` section back into blocks and fields.

**Decisions:**
- **The frame is shared the same way** (`read_entries`), and `read_document_section` returns a
  `DocSecurity` built in the arena it is given.

### `tests/binary_document.rs`

**What it does:** Pins the arena packer and unpacker against the owned code that is still in the
crate. 18 tests.

**Decisions:**
- **The owned writers, readers and decoders are the oracle.** They still run the original code, so
  a test packs or unpacks the same tree through both and compares what an outside reader sees:
  the bytes, the statistics and the text of every error. Comparing against recorded bytes is not
  possible, because a compiled file's `@CONFIG` holds the time of the compile and two runs of the
  unchanged binary never write the same bytes.
- **Corpus.** Every corpus file that compiles (`*_cloud_*` left out) has its `@DATA` and `@SECURITY`
  written both ways, is packed with `pack` and `pack_document` (sections compared), and is unpacked
  with `unpack` and `unpack_document` (the exported tree, the statistics and the errors compared).
  The test requires at least 55 data sections, 8 security sections and one file whose data the
  encoder rejects, so the corpus has to reach the cases the test claims to compare.
- **Hand-built trees.** One tree holds every value type, a local enum, a table, a group array, an
  object property and a security section, and the test requires every type tag in the statistics.
  24 failing values (an unsupported prefix with a position, tuples of 0 and 7, blobs and regexes
  with bad arguments or bad content, bad colours, dates and timestamps, an unresolved identifier,
  a nested-array node, an interpolated string, depth, string length, array length and object size
  one past the limit) are written as a simple property, in a table, in a group array and in a
  security field and compared; a separate test requires that each of them really fails.
- **Decoders.** Every single-byte edit (10 replacement values) and every truncation of the
  encoding of each of 17 values is decoded both ways: 2,563 comparisons of the error text and
  kind, the bytes consumed, the exported value, the statistics, and the panic. Nesting at, one
  past and three past the limit and counts and lengths at, one past and below zero are built byte
  by byte, because the encoder refuses to write them. Whole-file edits are not run: see the entry
  on binary serialisation. No edit makes either decoder panic, and the test requires it: until
  the entry on lengths below, a negative object key length did, and the test required that some
  edit did.
- **Sections.** Every truncation of a file with all four sections, and malformed sections (an
  unknown entry type, a wrong section id, an empty section, a value tag that is not a tag, an object
  property that decodes to another type), are unpacked both ways.
- **The loader.** `compile_with_dlm_from_str` is compared with the flow it replaced, rebuilt from
  the owned entry points (compile, clone, default security section, pack), on the corpus sources
  with no DLM modules. A file is compared only if the old flow agrees with itself across two
  compiles, because a quickfunction that returns an object lists its properties in hash order.

### `tests/dlm_document.rs`

**What it does:** Pins the document paths of the DLM pipeline and the Enhanced auditor against the
owned code that is still in the crate. 6 tests.

**Decisions:**
- **The owned entry points are the oracle.** `execute`, `EnhancedAuditor::new` and `start_audit`
  still run the original code, so a test runs the same compiled tree through both and compares
  what an outside reader sees: whether the run succeeded, its errors, warnings, executed modules
  and sizes, every file it wrote, and the security section it left on the tree. The files are
  compared after masking what changes from run to run (times, uuids, the compilation id, the key
  and the iv); the encrypted file's bytes are random, so only its length is compared. Both runs
  use the same directory path, because the key file records it.
- **Executor.** Eight corpus sources that need no password (a gzip file, two auditor-only files,
  three enum-only files, two with their own security section) run with the default security section
  put on the tree first, as the loader does, and again with the section removed so that the
  executor has to create one. The test requires that at least five runs write a key file, two an
  audit file, and four have the executor create a security section.
- **Auditor.** `security_01_keyfile_aes256` has every section the comparisons read. It is audited
  and then audited again after seven edits (nothing, one `@DATA` entry, one `@CONFIG` entry, one
  `@SECURITY` block, `@ENUMS`, `@SECURITY` and `@DLM` removed), and the audit file of the second
  compilation has to be identical for the owned and the document auditor and has to record the
  summary the unchanged code records for that edit. Those summaries were checked for six of the
  seven edits (all but the removed `@SECURITY` block) by running them through the unchanged tree
  built from a worktree of origin: they matched. The summary for the seventh, `2 added, 1
  modified`, follows from the same entry-count comparison as the `@DATA` edit but was not run
  through the unchanged tree. The
  auditor's own pattern never finds the snapshot it wrote, so the test appends the snapshot of the
  first compilation as a comment line in the form the pattern reads; without that the comparisons
  are not reached.
- **The trait's default method** is tested with an auditor that records the tree it is given: it
  has to receive the exported document.
- **The loader.** `compile_with_dlm_from_str` for six sources with modules is compared with the
  flow it replaced, rebuilt from the owned entry points (export, default security section, pack,
  `execute`): same modules and errors, and the outputs of both are decrypted with their own keys
  and must give the same data. The sizes are not compared, because two separate compiles stamp
  different times and draw different random values into the data, and gzip sizes them differently.
  `load_text` on four files with modules writes files that decode back to the data `load_text`
  returned; on the two auditor-only files its audit file equals the one the owned auditor writes,
  with the snapshot of the Enhanced auditor decoded, unpacked and compared for its data, enums
  and security (`@CONFIG` is left out because two compiles list its entries in a different order).
- **Values are compared in a canonical form.** A `DixValue::Object` is a hash map, so its `Debug`
  text lists the keys in an order that differs from one instance to the next.

### `Runtime/dix_data.rs`

**What it does:** `DixData`, the runtime view of a compiled file: every value flattened to a dotted
path (and to `path[i]` for array items), a prefix index over those paths, and the config, enums,
security and DLM sections.

**Decisions:**
- **Two constructors over one assembly.** `from_ast` takes an owned `DixScript`; `from_document`
  takes a `&Document` and does not consume it. Each reads its own tree into the same pieces (the
  flattened values, the enums table, the config, security and DLM sections) and hands them to
  `assemble`, which builds the prefix index and the struct. `@CONFIG`, `@ENUMS` and `@DLM` are the
  same owned types in both forms, so they go through the same extractors; `@DATA` and `@SECURITY`
  are read from the arena for a document.
- **What happens to an entry once its values are converted exists once.** `flatten_converted`,
  `flatten_table`, `flatten_group_array` and `flatten_object_property` take converted values, so the
  merging of two tables with the same path, the aggregate that is inserted for a table, the
  `path[i]` keys of a group array and the dropping of values that do not convert are the same for
  both forms. `flatten_entry` (owned) and `flatten_document_entry` (arena) only differ in how they
  read an entry and convert its values.
- **The runtime view is not built from the export.** Before, `load_text` exported the compiled
  document to an owned tree only to hand it to `from_ast`. `from_document` removes that export and
  the drop of the tree: 24.7M and 9.8M instructions on `elements_database.mdix`.

### `Runtime/dix_value.rs`

**What it does:** `DixValue`, the runtime value enum, and the conversion from the compiler's values.

**Decisions:**
- **`node_to_dix_value` is `ast_value_to_dix_value` for a node in an `Arena`.** It converts the same
  variants the same way: scientific notation and doubles to `Double`, an interpolated string to its
  template, an array and a nested array to `Array`, an enum value through the enums table (0 when
  the enum or the field is unknown), a tuple from the arguments that convert, and a blob or a regex
  only when its first argument is a string. Identifiers, calls, expressions, ranges, lambdas and
  errors give `None`, as before. The owned function and its callers (`DixData::from_ast`,
  `DixConverter`) are unchanged.

### `Runtime/merge.rs`

**What it does:** `MdixMerger`, the AST-level merge of two or more DixScript databases: conflict
strategies (`WeightedPriority`, `PrimaryWins`, `SecondaryWins`, `ThrowOnConflict`), the two-tier
order of `@DATA`, deep merging of tables, security blocks and enums, and array strategies.
`merge_files` and `merge_files_weighted` compile each path and merge the trees.

**Decisions:**
- **The merge works on owned trees.** `MdixMergeInput` holds a `DixScript` and `merge_all` returns
  one; the FFI builds those trees itself. A merge over `Document` was measured and not built: the
  export of each source is 25.2M and 50.1M in the two profiled runs (about 2,047M and 3,540M
  after the change below), the merge itself is 76.3M and 184.4M, and the owned trees' drops come
  on top of the export; the port would be about 1,000 lines and a change of the public input type.
- **`merge_files_weighted` compiles with a silent loader.** `DixLoader::new_silent()` returns the
  same results as `DixLoader::new()` and the failure text of a compile is in its `Err`, but it does
  not write the loader's log lines to stderr, which were a third of the cost of a merge.

### `Runtime/converter.rs`

**What it does:** `DixConverter`, the conversion between a compiled file and JSON, TOML, `.mdix` text
and the flattened map, in both directions.

**Decisions:**
- **Five methods read the arena `Document`:** `to_hashmap_document`, `to_mdix_document`,
  `to_json_document`, `to_json_flat_document` and `to_toml_document` (with `toml-support`). Each
  returns what the method of the same name without the suffix returns for `document.export()`. The
  `@DATA` walkers (`flatten_doc_entry`, `insert_doc_entry_into_json`, `insert_doc_entry_into_toml`,
  `categorize_doc_entries`, `format_node_for_mdix`) mirror the owned ones and read values through
  `node_to_dix_value`.
- **What both paths share.** `@CONFIG` and `@ENUMS` are owned types in a `Document`, so the code
  that reads them is common: `enum_table` builds the enum lookup, `write_mdix_head` writes the
  `@CONFIG` and `@ENUMS` blocks of `to_mdix` (moved out of `to_mdix` unchanged) and `finish_mdix`
  minifies or compacts the text. The owned entry points keep their signatures and behaviour.
- **`to_mdix_document` exports once when `inline_enum_values` is set,** because
  `inline_enum_values` rewrites an owned tree and that code is not duplicated. Every other option
  reads the arena.
- **Not converted:** `from_json`, `from_toml`, `from_hashmap`, `from_dix_data` and
  `inline_enum_values` build or rewrite owned trees.

### `tests/dix_data_document.rs`

**What it does:** Pins `DixData::from_document` against `DixData::from_ast`, which still runs the
original code. 8 tests.

**Decisions:**
- **`from_ast` of the export is the oracle.** Both constructors are given the same document and the
  same arguments, and what an outside reader sees is compared as text: every flattened key and
  value (objects with their keys in order, because an object is a hash map), the structural map, the
  entry count, `get_keys` for every prefix of every key (which reads the prefix index), and the
  config, enums, security, DLM, version and flags.
- **Corpus.** Every corpus file that compiles (`*_cloud_*` left out). The test requires at least 60
  files, 55 with data and config, 8 with a security section, 10 with a DLM section and 5 with enums.
- **Hand-built trees.** One tree has every value type, including the ones that do not convert (an
  identifier, a blob or a regex without a string, an unknown prefix), enum values known and unknown,
  and keys written with a dot, so the aggregates are built afterwards. One has every entry kind:
  two tables with the same path (merged, the first value of a key wins), a table whose properties
  all fail to convert (no aggregate), group arrays with items that fail, object properties that are
  not objects (ignored), and a key that is also a prefix of another. One has a security section with
  fields that do not convert and enum values, and the cases of a tree with no data, no enums, or
  nothing at all. A separate test requires that the view shows the data, so the comparisons cannot
  pass on two empty views.
- **The loader.** `load_text` and `load_from_str` are compared with the flow they replaced (compile,
  export, `from_ast`) over the corpus files with no DLM section and under 100,000 bytes. A file is
  compared only if the old flow agrees with itself across two compiles, because a few files compile to
  different values every time. `@CONFIG` is left out here, because a compile stamps it with its own
  time. At least 40 files are compared through `load_text` and 25 through `load_from_str`. Eight
  corpus files with DLM modules are copied to a scratch directory and loaded: the security section
  `load_text` returns has to have the blocks and fields of the compile's, not the one the pipeline
  completes for its own use, and the DLM section has to be the same. A source without `@DATA` is
  refused by both entry points when `throw_on_missing_sections` is set, and accepted without it.

### `tests/binary_hostile_counts.rs`

**What it does:** Pins the handling of counts read from a binary file. 8 tests.

**Decisions:**
- **Hand-made sections and a patched real file.** Each section reader is given a section whose
  entry count, or the count one level down (the fields of an enum or a security block, the
  properties of a table, the items of a group array, for the owned and the document readers where
  both exist), is `i32::MAX`, 1,869,377,347 (the letters `Colo` read as a count), `-1` or
  `i32::MIN`, and has to return an error. The header's section count is patched in a real packed
  file, and so is the name length of its first enum (set to zero, which is how the real abort
  happened); the checksum is recomputed so the change reaches the readers, and both unpack paths
  have to return an error.
- **The other direction.** The unmodified file unpacks on both paths, empty sections are still
  accepted, a negative count is named in the error, and a file with 3,000 data entries and an enum
  with 2,500 fields (both above the reservation cap) reads in full on both paths.
- **A panic is a failure and an abort is a crash.** Each case catches a panic and reports it, but an
  allocation failure cannot be caught: on the unchanged tree four of the five hostile tests end the
  test binary with `memory allocation of N bytes failed`, so they are run one at a time to see them.

### `tests/binary_hostile_lengths.rs`

**What it does:** Pins the handling of lengths read from a binary file. 6 tests.

**Decisions:**
- **Every place a name or a key is read.** Each reader is given a hand-made section whose first
  name has a length of `i32::MAX`, 2,000,000,000, `-1` or `i32::MIN`, for a config key, an enum
  name and a field name, a security block and field name, a simple property name, a table path, a
  group array path and a table property name (owned and document readers where both exist), and an
  object key (the owned and the node decoder), and has to return an error. The name length of the
  first enum in a real packed file is patched the same way with the checksum recomputed, and both
  unpack paths have to return an error.
- **The allocator is watched.** Whether a huge zeroed buffer is refused or handed out lazily depends
  on the machine (on the one used here it was handed out, and the read then failed on the end of the
  data), so a test that only looks at the result cannot tell a buffer of the claimed size from one of
  the size of the data. The test binary installs a global allocator that records the largest single
  request, and a test requires it to stay under 16 MiB while hostile lengths are read.
- **The other direction.** Empty names are accepted, a negative length is named in the error, and
  property names made of 4,095, 4,096, 4,097, 5,000 and 70,000 repeated characters (with a short
  prefix), an enum name of about 5,000 and an object key of about 70,000 read in full on both unpack
  paths.

### `tests/binary_header_validation.rs`

**What it does:** Pins the checks of the header and of the offset table of a binary file. 9 tests.

**Decisions:**
- **One field at a time in a real file.** The magic number, each of the three version bytes, the
  section count and the offset table position of a packed file, and the offset and the length of
  its first offset table entry, are patched with the checksum recomputed (which is what makes the
  file reach the check), and both unpack paths have to reject it with the message of that field:
  `Invalid magic number`, `Invalid version`, `Invalid section count: N`, `Invalid offset table
  position: N`, `lies outside the data`.
- **Both sides of each limit.** A section count of 0 and of 10, a position of 16 and an entry that
  ends exactly at the end of the data are not rejected for their value (they may fail further on,
  because the file does not hold what the header now claims, but never by a panic and never with
  that message). An entry whose end is one byte past the data, and one whose offset and length
  are `i32::MAX`, are rejected.

### `tests/merge_files_quiet.rs`

**What it does:** Pins that `merge_files` compiles with a silent loader and that nothing else about
it changed. 5 tests.

**Decisions:**
- **Behaviour is compared with what `merge_all` gives.** The flattened data of `merge_files_weighted`
  over two temp files is compared with the data of `merge_all` over the same sources compiled by
  the logging loader, and the error for a source that does not compile (an enum that is not
  declared; the parser recovers from a syntax error) and for a file that does not exist must be the
  text the loader returns, with the diagnostic in it.
- **Stderr is read in a child process.** The test binary is run again for one test
  (`child_process_work`) with stderr captured. A control run, which compiles with the logging
  loader, must show `[Info]` lines, so that the empty stderr of the merge run means something.

### `tests/converter_document.rs`

**What it does:** Pins the `*_document` methods of `DixConverter` against the owned methods, which
still run the original code. 6 tests.

**Decisions:**
- **The owned converter over `document.export()` is the oracle.** For one tree the test compares the
  flattened map (objects with their keys in order, because an object is a hash map), `to_json` and
  `to_json_flat` (compact and pretty), `to_toml`, and `to_mdix` under nine option sets (default,
  explicit default, minify, compact, no config, tabs, indent 4, inline enums, inline enums with
  minify). Results are compared whole, so an error text counts too.
- **Corpus.** Every corpus file that compiles (`*_cloud_*` left out), at least 60 files, 55 with data
  and config and 5 with enums, and at least ten comparisons per file.
- **Hand-built trees.** One has every value type, including the ones that do not convert or that
  `to_mdix` writes as nothing (an identifier, a blob without a string, an unknown prefix) and enum
  values known and unknown. One has every entry kind: tables with the same path, a table whose
  properties all fail, group arrays at a path and at a deeper one, object properties that are not
  objects, and keys that are prefixes of other keys. One has imported enums, with names that
  flatten to a taken name, and requires the renamed text in the output. One has no data, no enums
  or no config, and one has nothing at all. A last test requires that the converters leave the
  document unchanged.

### `tests/lazy_logging.rs`

**What it does:** Pins the lazy logging entry points of `ErrorManager`: `would_log` and the four `log_*_with` forms. 7 tests.

**Decisions:**
- **A closure that must not run.** On a silent manager, and for a level below the filter (Debug under
  the default Info filter), the closure is counted and must run zero times and nothing may reach the
  log buffer. Lowering the filter with a debug mode makes the same call run it once.
- **Same line as the eager form.** For each of the four levels two managers log the same text, one
  with `log_x(&text)` and one with `log_x_with(|| text)`, and the buffers must match once the
  timestamps are dropped.
- **No lock while the closure runs.** The closure reads the manager (`would_log`,
  `get_log_contents`) while it builds its message; the test runs in a thread and fails after 20
  seconds if that deadlocks.
- **Loader level.** A silent loader and a logging loader compile the same source to the same JSON.

### `tests/config_token_split.rs`

**What it does:** Checks that `split_config_tokens`, which now moves tokens, returns what the
cloning version returned. 9 tests.

**Decisions:**
- **The old algorithm is the oracle.** The test file holds the splitter as it was, with `to_vec`
  copies, and compares both results token for token (type, line, column and section) on streams of
  every shape the splitter treats differently: no `@CONFIG`, `@CONFIG` first, in the middle and
  last, parentheses inside the section, unclosed before another section, unclosed at the end, no
  opening parenthesis, and an empty source.

### `tests/lexer_golden.rs`

**What it does:** Pins the whole output of the lexer with hashes recorded from the lexer before the speed pass. 1 test.

**Decisions:**
- **What is hashed.** For each input: every token with its line, column and section, the metadata,
  the prefixed-constructor and static-call lists, and the lexical errors (type, message, line,
  column, suggestion, source line, indicator, severity), under both error strategies, through
  `Tokenizer::new` (text) and `new_from_bytes`. The two entry points must agree on every valid UTF-8
  input, and the test asserts that along the way.
- **Inputs.** 43 hand-written edge cases (every token family, malformed forms, invalid UTF-8),
  every one-byte input, every pair of a byte and `x`, every two-byte and three-byte string over a
  40-byte alphabet (also after `@QUICKFUNCS(` and `@RAW(content -> `), 20,000 random strings, and
  `elements_database.mdix`, `Configuration.mdix` and `ComplexFull.mdix`. 53 hashes in all.
- **Recording.** The hashes were taken by running this file against the original `lexer.rs`.
  `LEXER_GOLDEN_RECORD=1` prints them again for a change of output that is meant.
- **Both layouts of the token text.** The same hashes hold with and without `--features fast-lexer`:
  `TokenText` prints exactly like the `String` it replaced, and the CI job runs this file under both.
- **The compact scanner is checked here too.** Every run is repeated with
  `tokenize_compact().to_tokens()` under the same strategy and entry point, and must give the same
  tokens, metadata and errors as `tokenize()`: on the whole input set (every byte, every pair and
  triple over the 40-byte alphabet, the prefixed forms, 20,000 random strings, three real files), not
  only against the recorded hashes.

### `tests/lexer_compact.rs`

**What it does:** Checks that `tokenize_compact().to_tokens()` returns what `tokenize()` returns, on the
cases the compact scanner decides for itself. 31 tests.

**Decisions:**
- **Named cases where a wrong decision shows.** Numbers that start with `0` (including `0x` and `0b`
  near misses), the digit count at which an integer leaves the compact path, every keyword with its
  near misses, `-` between words and numbers, strings and comments of every shape, `{` in and out of a
  raw block, and the odd bytes (DEL, NUL, form feed, invalid UTF-8). Each case is compared token by
  token (type, line, column and section, which `Token::eq` leaves out), with the metadata, the call
  lists and the lexical errors, under both error strategies and through both entry points.
- **Strings with escapes.** Named cases for every escape, a backslash before a newline, a quote or a
  multibyte character, an escape that leaves the string unterminated, a backslash at the end of the
  input, and what follows an escaped string (line and column); invalid UTF-8 beside an escape; a sweep
  of every string of up to five bytes over nine bytes that decide escapes (quote, backslash, newline,
  `n`, `q`, both bytes of `é`, `0xFF`) after `"`, after `'` and after `x `; a check that
  `CompactTokens::string_value` is the text of the full scanner's token, and that a hand-made span
  ending in a backslash is not read past.
- **Numbers, dates and colors.** Named cases for every shape and every near miss: suffixes (`f`, `F`,
  `L`, `l`, after a dot, after an exponent), exponents (no digit, a sign, `_` and `-` after it, a huge
  or tiny value), dates (a negative first group, a third dash, a dot, a letter after it), timestamps
  (a fraction with no digit, a second dot, every byte after a zone, a zone with no colon, a second `T`),
  hex colors (zero to fourteen digits, a non-ASCII byte), the same in every kind of section and on
  invalid UTF-8; four sweeps (every sequence of up to five pieces after `1`, `-1`, `0` and `1.5`;
  after `1-1-1`, `1-1`, and two time prefixes; every string of up to five bytes after `#`); and a check
  of the kinds, the spans and the column after a suffix.
- **Comments and strings with a delimiter.** Named cases for block comments (`/*/`, `/**/`, nested
  openers, a newline or a carriage return inside, no end), backtick strings (a newline, an escape
  that is not one, a delimiter next to a delimiter, no end), `$` strings in every kind of section
  (braces, quotes inside braces, every escape, a backslash at the end, a newline, `é`, no end), the
  same on invalid UTF-8; six byte sweeps (up to six bytes after `/*`, after a backtick, after `$"` and
  `$'` in QuickFuncs, and after `$"` in Data, where it is not a string); and a check of the kinds, the
  spans, the text of a `$` string (`string_value`) and a hand-made span that ends in a backslash.
- **Radix, long and separated numbers, constructors and sections.** Named cases for hex and binary
  (no digit, `_` anywhere, the `i32` and `i64` limits on both sides, a suffix with and without a
  letter after it, a `.` or an `e` after it), long and separated decimals (a `_` before, after and
  between digits and around a `.`, the limits again, an `L` after a fraction or an exponent, a dash
  after a fraction), every constructor shape and near miss, every section name in both cases and
  every near miss; invalid UTF-8 beside each; sweeps of every sequence of up to five pieces after
  `0x`, `0X`, `0b`, `0B` and five decimal prefixes, of up to four pieces of constructors, section
  names and strings with and without `@QUICKFUNCS(` before them, and of five bytes after `@`; and a
  check of the kinds, spans and values.
- **Sweeps.** Every operator of two and three characters, and every string of up to three pieces over
  32 characters that decide the cases, alone and after `@RAW(content -> `, `@QUICKFUNCS(` and
  `@DATA(` (about 40,000 inputs).
- **Bug injection.** 27 guarded mutants of `scan_compact`, `scan_compact_number`, `keyword_kind` and
  `to_tokens` were run against `lexer_compact`, `lexer_golden`, `lexer_logos_parity` and the keyword
  unit test: 23 were caught, 1 is equivalent (bailing to the full scanner more often is always safe),
  and 3 survived because the explicit `0x`/`0b` check they changed was dead code, which was removed.
  Two mutants that only the golden test caught (a dash joining words in a QuickFuncs body, byte
  `0x7F`) got named cases here.

### `tests/lexer_fast_paths.rs`

**What it does:** States what each fast path of the lexer must do, against references that do not share its code. 7 tests.

**Decisions:**
- **Whitespace.** 16,400 random runs of 0 to 40 bytes over space, tab, carriage return and newline
  are put before a token, and the token's line and column must equal those from the plainest rule
  (a newline starts a line, every other byte is a column); the same for a run that ends the input.
  Runs of 16 bytes and more cross from the short loop to the vector path.
- **Keywords.** The 36 words, copied from the old `phf` map, must each be a keyword (`true` and
  `false` a `Bool`), and the word with a byte added, a byte removed, upper-cased or its last letter
  changed must not be.
- **Text spans.** The same source with multi-byte characters gives the same tokens from text and
  from bytes, and a string literal whose bytes are not valid UTF-8 has the empty text.
- **Positions.** A source built from known pieces (identifiers, numbers, punctuation, a color, a
  dash identifier, tabs, `\r\n`) gives each token the position the pieces before it imply.

### `tests/lexer_logos_parity.rs`

**What it does:** Checks that everything `benches/lexer_vs_logos.rs` times does the same work. 9 tests.

**Decisions:**
- **Why it exists.** A throughput comparison is only worth reading if everything timed does the same
  work. The test fails when the `logos` lexer stops finding the same tokens as DixScript's in the same
  order on any input of the bench (the seven synthetic inputs of `lexer_throughput`, the generated `hex_heavy` and, when
  `mdix_files` is present, `elements_database.mdix`), when the compact scanner stops agreeing with
  `tokenize`, or when the line and column strategies stop agreeing with each other. The bench workflow
  runs it first, in release.
- **Compared by family, in order.** A number of any form is a number, every operator and symbol is
  punctuation, a backtick string is a string (as in the hand-written lexer), and so on, because
  DixScript's tokens carry line and column and `logos` tokens carry a byte span. A mismatch panics
  with the three tokens before and after the first difference.
- **Compact equals rich.** On every bench input and on seven small hand-written groups,
  `tokenize_compact().to_tokens()` has as many tokens as `tokenize()`, each equal (`Token::eq` ignores
  the section, so the test compares it too), the same metadata and lists, and the stream ends with
  `Eof`.
- **The six strategies agree.** They find the same tokens; the table of newline offsets the scan
  builds equals the one a separate `memchr` pass builds; and the position the table gives for a token,
  by cursor and by binary search, equals the one tracked in the loop and (on a sample of 200 tokens per
  input, because counting bytes is slow) a plain count of the bytes. Eight small inputs cover the
  empty input, only whitespace, no trailing newline, a comment at the end, strings with newlines and
  `\r\n`.
- **Small cases.** Seven hand-written strings (numbers, dates, strings, words, operators, comments,
  colors) pin the families the generated inputs do not reach.
- **Fixtures.** `fixture_inputs_in` reads the `*.mdix` files of a folder: sorted by path, named
  `fixture_` and the file stem with every character other than a letter, a digit, `_` and `-`
  replaced by `_` (a name that is taken gets `_` added), empty and non-UTF-8 files skipped. One test
  writes a temporary folder with eight files (two that clean to the same name, an upper-case
  extension, a dash, a `.txt`, an empty file and one that is not UTF-8) and a folder named
  `folder.mdix`, and checks the names and texts, and that a missing folder gives none. A second test
  runs the compact-equals-rich check on every real fixture and on a sample with hex, binary, `L`,
  `_`, a number too big for an `i32`, a color, the three prefixed constructors and a section, and
  checks that the sample's compact stream has each of those kinds (a sample that does not reach them
  would say nothing about them). Thirteen mutants of the loader were run: twelve caught, one
  equivalent (a folder named `*.mdix` is skipped anyway, because reading it fails). The first run
  left the dash one alive, and the test got a file with a dash in its name.
- **`stored_tokens`.** One test checks that the `logos` function timed as `logos_stored` returns the
  tokens `count_tokens` counts, with the kinds `kinds` gives, in order, with spans that are inside the
  input and do not overlap.

### `benches/lexer_classes.rs`

One input per token class (20,000 tokens of random content with a fixed seed): DixScript's compact scan against logos (stored). Random content matters, because a small repeated file lets the branch predictor learn it, which flatters branchy code. The manual workflow `lexer-gap.yml` runs it with `lexer_vs_logos` before and after a change and prints the ratios per runner.

### `benches/lexer_vs_logos.rs`

**What it does:** Lexer throughput of DixScript against `logos`, in bytes per second, on every input of `benches/support/lexer_inputs.rs`, and what line and column tracking costs.

**Decisions:**
- **Five numbers per input.** `dixscript` is `Tokenizer::new(..).tokenize()`, which builds line, column
  and owned text for every token. `dixscript_compact` is `tokenize_compact()`: a kind, a span, a line
  and a column per token, 20 bytes, no text. `dixscript_compact_to_tokens` adds `to_tokens()`, what a
  caller that still wants rich tokens pays. `logos_spans` iterates a `logos` lexer and keeps nothing:
  how `logos` is normally used, and the fastest a generated lexer gets. `logos_owned` collects a kind, a
  start and an owned copy of the text of every token that has text, which is closer to what `dixscript`
  builds (it still tracks no line or column).
- **The line and column study, six more.** Unless `LEXER_LINE_COL_STUDY` is `0`, `false`, `off` or
  `no`, each input also gets six `lc_*` functions from `benches/support/line_col_model.rs`:
  `lc_inline_20b`, `lc_none_20b`, `lc_none_12b`, `lc_table_in_scan`, `lc_table_pass` and
  `lc_table_all_positions`. They run a stand-in scanner, so their difference is the strategy and
  nothing else; they say nothing about the shipped scanner's speed, which is the `dixscript_compact`
  row. The workflow has an input for it (`line_column_study`, on by default).
- **Run it:** `cargo bench -p dixscript --bench lexer_vs_logos` (`-- --quick` for a fast pass; add
  `--features fast-lexer` for the inline-text build). At the start of a run it writes
  `lexer_vs_logos_meta.json` next to the Criterion output (bytes and token counts per input, the compact
  and stand-in counts too), and `scripts/lexer_throughput_summary.py` turns the Criterion output into
  MB/s and tokens/s tables with the DixScript / logos ratios, and a second report for the study: MB/s
  per strategy and the change against tracking in the loop. Results of an older run without the new
  functions still render.
- **Workflow.** `.github/workflows/lexer-throughput.yml` (manual) runs the parity test, the bench, the
  existing `lexer_throughput` bench when asked, and writes the tables to the run summary and an
  artifact. The `runners` input chooses the machines (`linux-x64`, the default, `linux-arm64`,
  `windows-x64`, `windows-arm64`, `macos-arm64`, `macos-x64`, or `all`) and `repeat` (1 to 3) runs each
  one again on a fresh machine: one job per leg, and the shared x64 Linux pool hands out different
  CPUs (run 9, three repeats: an Intel Xeon Platinum 8573C, an AMD EPYC 9V74 and an EPYC 7763). When
  more than one leg ran, a last job runs `scripts/lexer_throughput_compare.py`, which puts every
  ratio for every machine in one report with the median and the spread. The absolute MB/s of a run
  depend on the machine and the ratios move much less, but not by nothing: compact / logos (spans) on
  `elements_database` was 0.94, 1.07 and 1.20 on those three CPUs, so a change smaller than the
  spread needs more than one run to be believed. `lexer_vs_logos` is also a target of `scripts/run_benches.py` and a choice of the bench
  publisher.
- **logos is a dev-dependency, version 0.15.** logos 0.16 needs Rust 1.80 and the MSRV job runs 1.75;
  0.15.1 declares 1.74 and builds on 1.75 (checked). Only this file and the parity test name the crate.
  Adding it added four packages to `Cargo.lock` (`logos`, `logos-derive`, `logos-codegen`, `beef`) and
  changed nothing else in it.
- **Drop-in fixtures.** A `.mdix` file put in `benches/fixtures/lexer/` (its README says how) is run
  as `fixture_<file name>` with `dixscript`, `dixscript_compact` and `dixscript_compact_to_tokens`,
  in a group of its own after the others: no `logos` function (it has no rule for the prefixed
  constructors a real file uses) and no `lc_*` (the stand-in scans a subset of the language). The
  meta file gets the fixture's byte and token counts with `dixscript_only`; the summary script reports
  the fixtures in a table called `Inputs without a logos column` and keeps them in its JSON, and the
  cross-runner report shows them in every metric they have a value for. Added so that files that are
  not in the repo's corpus, such as hex-heavy UI files, can be timed without editing the bench. With
  no file in the folder nothing changes. Five files from the `msx` and `mid-engine` repositories are
  committed there (the README says which and at what commit): the compact scanner stores none of
  their tokens as `Rich`, 469 of the 32,448 tokens of `msx_all` are bare `#rrggbb` colors, and none
  of them has a `0x` or binary number, so `hex_heavy` stays the only input that has those.
- **Every runner, run 11.** One leg each of `linux-x64`, `linux-arm64`, `windows-x64`,
  `windows-arm64`, `macos-x64` and `macos-arm64` (commit 8364fd6): five legs produced results;
  `macos-arm64` was never given a machine (`The job was not acquired by Runner of type hosted even
  after multiple attempts`, a GitHub capacity message), so the run is marked failed though no leg
  failed. On the Arm leg (Neoverse-N2) the compact scan is 0.61 to 0.85 of `logos` (spans), the
  weakest leg (the x64 ones: 0.79 to 1.53). The macOS x64 leg (an i7-8700B) swings by 40 percent in
  both directions between strategies in the stand-in study, so it is not readable.
- **`logos_stored`.** The group has a function that keeps a kind and a span per token in a `Vec` (see
  `stored_tokens`), and the summary has a column for it and a ratio `compact / logos (stored)`; the
  cross-runner report has the same. The column is optional in the script, so criterion output from
  before it still renders. Added because `logos (spans)` keeps nothing and calls `black_box` on every
  token, which is not the work `compact` does (see the last Fixes entry).
- **All six runners, runs 14 and 15.** Run 14 was the first with every leg, `macos-arm64` (an Apple
  M1) included. In run 15, compact over `logos` (spans) is, as the median of the six legs for each
  input: 0.86 `small_10kb`, 0.99 `medium_100kb`, 0.81 `large_1mb`, 1.01 `elements_database`, 1.14
  `string_heavy`, 0.86 `comment_heavy`, 0.90 `quickfuncs_heavy`, 0.91 `whitespace_heavy`, 0.70
  `hex_heavy`. The Windows legs are low on the larger inputs (`large_1mb` 0.56 on arm64 and 0.70 on
  x64, against 0.79 and 1.00 on the Linux legs; `elements_database` 0.61 and 0.81, against 0.96 and
  1.30): that is the allocator and not the scan (last Fixes entry). The full scanner is also clearly
  worse, next to `logos` (owned text), on two inputs that allocate (`string_heavy` 0.38 and 0.33 and
  `quickfuncs_heavy` 0.55 and 0.56 on the Windows legs, against 0.59 to 0.92 and 0.81 to 1.10 on the
  others); the heap is the likely cause, not tested.

### `benches/support/lexer_inputs.rs`

**What it does:** The inputs of the lexer benchmarks: the generators of `lexer_throughput.rs`, copied unchanged, `generate_hex_heavy_input`, the real chemistry file, and the drop-in fixtures.

**Decisions:**
- The generators are copied, not shared, so `lexer_throughput.rs` is untouched and a number from either
  bench is measured on the same bytes. Included with `#[path]` by the bench and the parity test.
- **`hex_heavy`.** 4,000 entries in rotation: a hex number that fits an `i32`, a lower-case hex
  address, a hex number too big for one with the `L` suffix, a binary number, a binary number with
  `L`, and a hex color (about 114 KB, 12,003 tokens). The repo's own files have ten hex numbers, so
  before this input the hex and binary forms, which the compact scanner reads from its slow path,
  had no throughput number. It is in `all_inputs`, so `logos` has a column for it and the parity
  test checks it.
- **Fixtures.** `fixture_dir()` is `benches/fixtures/lexer/` and `fixture_inputs()` reads it with
  `fixture_inputs_in(dir)` (the rules are in the parity test section). They are not in `all_inputs`:
  nothing compares them with `logos`, and the parity test must not ask `logos` to lex a prefixed
  constructor.

### `benches/support/logos_lexer.rs`

**What it does:** A `logos` lexer for DixScript's token families.

**Decisions:**
- **Three ways of running it.** `count_tokens` iterates to the end and keeps nothing, with `black_box`
  on every token and span (the column `logos (spans)`). `stored_tokens` keeps a kind and a span, 12
  bytes, per token in a `Vec` (`logos (stored)`): what `DixScript compact` does without line and
  column, so the fair target for it. `owned_tokens` also copies the text (`logos (owned text)`).
- **Same families as the hand-written lexer.** Comments (line, and block by a callback that scans to
  `*/`), section names, the three string forms, hex colors, dates and timestamps, hex, binary, float
  and integer literals with their suffixes, the 36 reserved words, identifiers with inner dashes, and
  every operator. Reserved words are `#[token]`s, so `logos` resolves them inside its automaton, which
  is what its speed is built on.
- **What it leaves out.** Line and column, the text of a token, lexical errors with suggestions, and
  the section-dependent rules (`$"..."` only in `@QUICKFUNCS`, dashes in identifiers only outside it).
  The benchmark inputs do not depend on those, which the parity test checks.
- `owned_tokens` adds the text copies that the hand-written lexer makes, for the `logos_owned` number.


### `benches/support/line_col_model.rs`

**What it does:** One small scanner, six ways of producing line and column, for the line and column
study of `benches/lexer_vs_logos.rs`.

**Decisions:**
- **A stand-in, on purpose.** It scans words (with the keyword list), numbers, strings, `//` comments
  and symbols, and nothing else, so that what differs between two functions is how line and column are
  produced and how big the stored token is. The scanning core is one generic function with two
  constants (track in the loop, push newline offsets); each strategy is its own `#[inline(never)]`
  function, because when all of them shared one function a change to one moved the code of the others
  and the results shifted by up to 10 points.
- **The six.** `inline_20`: a 20-byte token with line and column tracked in the loop. `none_20`: the same
  token with nothing tracked (the difference is the cost of tracking). `none_12`: a 12-byte token with
  nothing tracked (the ceiling). `table_in_scan`: 12-byte tokens and the scan pushes the offset after
  every newline into a table. `table_pass`: the table built afterwards by one `memchr` pass.
  `table_all_positions`: `table_in_scan`, then a position for every token with a cursor that only moves
  forward, which is what turning every token into a rich token costs.
- **Tested.** `tests/lexer_logos_parity.rs` checks that the six find the same tokens and that the table
  gives the position the loop tracks (cursor and binary search) and a plain count of the bytes gives.
- **Measured here, not shipped.** The strategies are for the decision about the real token; nothing in
  `src/` uses them.

### `tests/value_resolution_scaling.rs`

**What it does:** Compiles a generated source of 400 resolved calls and one of 1,600 and
requires the larger to take less than 7 times as long.

**Decisions:**
- It compares two timings from the same process, so machine speed cancels out. Linear
  growth gives about 4.3 and a search of the whole tree per call gives about 10; the limit
  of 7 sits between them. Each size is timed three times and the fastest is used.
- Each call follows a data entry of 100 values, so a whole-tree search per call has a lot to
  walk past. With 20 values the old behavior only reached 7.6 and the test passed it.

**Tests:** `cargo test -p dixscript --test value_resolution_scaling`

### Fixes and Problems: value resolution

- **Quadratic write-back.** `replace_value_in_ast_by_location` searched the whole data tree
  for the node at each resolved call's position, depth first, and ignored its `location`
  argument. With N calls in a tree of N nodes that is N squared. A 4x larger input took 16x
  as long in that function. The suspect in `arena-ast.md` (the formatting and timestamp in the
  loop) was not the cause. Found by comparing callgrind profiles of a 4x and a 16x input.

### Fixes and Problems: arena AST pilot

- **`Compiler/AST/mod.rs`:** a comment on the `ElemType` re-export read "new typed-collection
  element type", which is history rather than explanation. It was removed.
- **`Compiler/Core/SectionParsers/security_section_parser.rs`:** the parser had no tests and no
  documentation section. The conversion was checked with a throwaway before and after harness:
  the loader's tokenize, config and parse stages run over the 84 corpus files and 28 crafted
  sources (valid scalars, an empty section, and malformed sections), each crafted source under all
  three error strategies (84 runs), dumping the parsed section and the parse diagnostics. The
  output was byte-identical across the 168 runs. Fourteen of them contain the `Value::Error`
  fallback's message, so a change to it would show in the diff.
- **The first harness missed the fallback.** It ran only the default `halt` strategy, under which
  the parser gives up before it reaches the `Value::Error` stand-in for a missing value, so that
  path was uncovered. Running the crafted sources under `continue` and `recover` reached it. A
  deliberate bug in the integer arm showed up in the first harness's diff.
- **`tests/security_section_tests.rs`:** the parser accepts any block name, so `bogus -> { a = 1 }`
  parses. Rejecting it is the semantic analyzer's job, and a test records this.
- **Where the arena stops paying:** the sections are parsed in parallel, so each parser builds
  into its own arena and exports at the end of its section. That adds a copy, and it stays until
  the arenas can be merged by id offset and consumers read a `Document`.

### Fixes and Problems: arena AST RAW and SCHEMA parsers

- **`Compiler/Core/SectionParsers/raw_section_parser.rs` and `schema_section_parser.rs`:** both
  conversions were checked with a throwaway before and after harness: the loader's tokenize,
  config and parse stages run over 22 crafted `@RAW` sources and 21 crafted `@SCHEMA` sources, each
  under all three error strategies (129 runs), dumping the parsed section and the parse and
  lexical diagnostics. The baseline came from the original parsers and was identical across two
  runs. The converted parsers' output was byte-identical to it. Six of the runs contain the
  `Value::Error` fallback's message, so a change to it would show in the diff. The corpus holds no
  `@RAW` and no `@SCHEMA` section, so no corpus file was run through this check.
- **Every strategy is run.** Under the default `halt` strategy the `@RAW` parser gives up on a
  block with a missing value before it reaches the fallback, so a halt-only harness would not cover
  it. The harness runs `halt`, `continue` and `recover` for every source, as the pilot's did.
- **`tests/raw_parser_tests.rs` and `tests/schema_parser_tests.rs`:** neither parser had direct
  tests, only loader tests that cannot see positions or diagnostics. The new files hold fourteen
  and ten tests, and all of them passed on the original parsers before the conversion and on the
  converted ones after it. Six deliberate bugs were injected to check them: a `Long` value off by
  one, an error message that dropped the key, a `using` block dropped on export, a
  `first_error()` that never recorded, the arguments reversed, and an `alloc_value_list` that
  returned a run one entry short. Each was caught by the tests that check that behaviour, and the
  last one also by the `alloc_value_list` doctest.
- **`Compiler/AST/arena/mod.rs`:** the only code that built a list run was `import_value_list`,
  which is private to the arena module, so a parser could not allocate the argument list of a call.
  `Arena::alloc_value_list` was added, with documentation, a `# Panics` section and a doctest. The
  other list kinds get the same kind of allocator when the parser that needs one is converted.
- **Behaviour recorded, not changed:** under `halt` a `@RAW` block with a missing field value is
  dropped whole, a duplicate block name is reported and the later block wins, `@SCHEMA` raises the
  error through `first_error()`, and under `continue` the `@SCHEMA` parser ends the section at the
  first bad field while `recover` resumes at the next one.
- **Comments:** the history and the em dashes were removed from the comments in both parsers.
  Three diagnostic strings that contain an em dash were left as they are, because the text is
  shown to users and a change would alter the diagnostics.
- **Where the arena stops paying:** the same as in the pilot. Each converted parser builds into its
  own arena and exports at the end of its section, which adds a copy until the arenas can be merged
  by id offset and consumers read a `Document`. The `@RAW` and `@SCHEMA` sections are small, so the
  cost is small too.

### Fixes and Problems: arena AST @DATA parser

- **`Compiler/Core/SectionParsers/data_section_parser.rs`:** the conversion was checked with a
  throwaway before and after harness: the loader's tokenize, config and parse stages run over
  the 84 corpus files and 218 crafted sources (89 `@DATA` sources harvested from the existing
  tests and 129 written for each production and error path), each under all three error
  strategies (906 runs). The crafted sources dump the parsed section and the diagnostics in full.
  The corpus files dump the entry count and a hash of the section's `Debug` and `Display` text,
  because their dumps run to megabytes. Sections parse in parallel, so the diagnostic lines are
  sorted before they are compared. The original parser's output was identical across two runs,
  and the converted parser's output was byte-identical to it.
- **The first crafted sources did not test calls.** They wrote calls as `~f(1)`, the form used to
  define a function in `@QUICKFUNCS`. In `@DATA` a call is written `f(1)`, so those sources
  failed at the `~` and never reached the call-argument parsing, which holds one of the three
  scratch stacks. This was noticed while recording the test cases, because a case that should have
  parsed gave no section. The sources were corrected, the original parser was swapped back in to
  record a new baseline, and the comparison was repeated: 906 runs, byte-identical.
- **`tests/data_parser_tests.rs`:** 35 tests. A first set of six injected bugs (missing truncation
  in the array, object, call and tuple wrappers, a `Long` off by one, a wrong imported enum name)
  showed gaps in the tests. The array and tuple truncations and the `Long` were caught. The object
  and call truncations and the enum name were not caught by a test that could fail only because
  of them, because no test put an object in an object, a call in a container in a call, or an
  imported enum in the three-part form the code handles. Tests for each were added and the check
  was repeated with nine bugs (the four call wrappers counted separately). All nine are now caught:
  16 tests failed and one was killed by the memory blow-up described above. The four call-wrapper
  bugs were injected together, so which of them each test catches was not separated.
- **The group array's truncation cannot be observed.** Group arrays appear only at the top level of
  the section, never inside another list, so a leaked entry cannot reach an enclosing list. The
  truncation stays because it costs nothing and keeps the rule simple, but no test can fail without
  it.
- **Behaviour recorded, not changed:** an array nested 66 deep reports the limit of 64, a call
  nested 12 deep parses without a diagnostic, and a failed nested array under `continue` keeps
  the elements before the error (`[1, [2 3], 4]` gives `[1, [2], 4]`).
- **`NOTICE` header:** the file's header named the section "Compiler/Core/SectionParsers/
  data_section_parser.rs", but `compiler.md` only had a combined entry for the four parsers, so the
  heading did not exist. The section above is that heading.
- **Where the arena stops paying:** the same as in the earlier parsers. The section is built in its
  own arena and copied out at the end, which adds a copy until consumers read a `Document`. The
  scratch stacks do remove a temporary `Vec` per list, but this was not measured.

### Fixes and Problems: arena AST @QUICKFUNCS parser

- **`Compiler/Core/SectionParsers/quickfuncs_section_parser.rs`:** the conversion was checked with
  a throwaway before and after harness: the loader's tokenize, config and parse stages run over
  the 84 corpus files and 204 sources (18 harvested from the existing tests and 186 written for
  each statement, expression and error path), each under all three error strategies (864 runs).
  The crafted sources dump the parsed section and the diagnostics in full. The corpus files dump
  the function count and a hash of the section's `Debug` and `Display` text. The diagnostic lines
  are sorted before they are compared, because sections parse in parallel. The original parser's
  output was identical across two runs, and the converted parser's output was byte-identical to it.
- **The crafted sources were checked before the conversion.** After the `@DATA` parser's sources
  turned out not to reach the code they were written for, the baseline was searched for each
  construct (`if`, `chk`, lambdas, interpolated strings, ternaries, postfix chains, constructors)
  before any code was changed, and every one was present.
- **`tests/quickfuncs_parser_tests.rs`:** 41 tests, designed with the `@DATA` lessons in hand:
  nested lists of every kind that share a scratch stack, in both the failing and the passing form.
  Ten injected bugs (the truncation removed from each of the six list wrappers, the `elif` chain
  nested in the wrong order, the `__call__` method name changed, the dotted join in value
  conversion changed, and the interpolation sub-parser not handing the arena back) were all caught:
  23 tests failed and two were killed by the memory blow-up. The bugs were injected together, so
  where several of them break the same test, which of them it catches was not separated.
- **Behaviour recorded, not changed:** after a malformed list the parser's recovery turns the
  tokens that follow the error into expression statements. For example `return [1, [2 3], 4]`
  under `continue` gives `return [1, [2]]` followed by the statements `3`, `null`, `null`, `4` and
  `null`. A call, an array or a parenthesis nested 66 deep stops being parsed part way, so the
  recorded section is cut off at the depth limit and the diagnostics are a run of `Expected ')'`
  or `Expected ']'` errors, not a message about nesting.
- **`NOTICE` header:** the file's header named the section "Compiler/Core/SectionParsers/
  quickfuncs_section_parser.rs", but `compiler.md` only had a combined entry for the four parsers,
  so the heading did not exist. The section above is that heading.
- **Dead code left as it was:** `parse_interpolated_expression`, the `MAX_STUCK_COUNT` constant and
  the `last_position` and `stuck_count` fields are never used, and the compiler already warned
  about them. The method was converted so the conversion is complete, and none of the four was
  removed.
- **Where the arena stops paying:** the same as in the earlier parsers. The section is built in
  its own arena and copied out at the end, which adds a copy until consumers read a `Document`.
  This completes the section parsers; every consumer still reads the owned types.

### Fixes and Problems: merging the section arenas

- **`Compiler/Core/general_parser.rs`:** the change was checked with a throwaway harness that runs the
  loader's tokenize, config and parse stages over the 84 corpus files and 422 crafted sources (the
  `@DATA` and `@QUICKFUNCS` ones from the parser checks), each under all three strategies (1,518
  runs). It hashes every section of the AST that `parse` returns (data, quick functions, security,
  schema, raw, imports, DLM and enums) and the diagnostics. The output of the pristine origin and of
  the changed tree is byte-identical, and each is the same on a second run. The hash of the whole
  file and of `@CONFIG` is left out, because the compiler's output is not deterministic across runs in
  the order of the `@CONFIG` entries (a `HashMap`), and including it made the baseline differ from
  itself.
- **The first comparison compared a binary with itself.** The harness for the pristine origin and for
  my tree were first built into one shared target directory, and cargo did not rebuild the library for
  the second tree, so both binaries were the same program and the "byte-identical" result meant
  nothing. This was noticed because a check of the two binaries found them equal. The two were
  rebuilt one after the other, with `cargo clean -p dixscript` between them, and each was checked for
  symbols that only the changed tree can contain (`ArenaOffsets`, `parse_section_doc`, `into_arena`,
  `assign_section_to_document`) before the comparison was repeated. Building a second full target
  directory also filled the disk.
- **`tests/arena_merge.rs`:** see the Fixes entry in `arena-ast.md`. Ten injected bugs were each
  caught by the main merge test, after two were found to go undetected by the first version.
- The arena of a parser is appended whole, so the `Document` that `parse_document` returns also holds
  the unreferenced nodes that a failed sub-expression left behind. They are harmless and are copied by
  the merge. A section that fails to parse at all returns no arena and adds nothing.
- **Not changed in that drop:** the loader and the language server still called `parse`, and the
  analyzers still read the owned AST. Nothing outside `general_parser.rs` called `parse_document`.
  The loader has called it since the `@RAW` analyzer moved (see the last entry below).

### Fixes and Problems: the `@RAW` analyzer reads the Document

- **`Compiler/Core/SectionAnalyzers/raw_section_analyzer.rs`, `general_semantics_analyzer.rs` and
  `Runtime/loader.rs`:** the change was checked with a throwaway harness that runs the loader's
  tokenize, config, parse and semantic stages over the 84 corpus files and 21 crafted sources, the
  crafted ones under all three strategies (147 runs, 2,198 lines). It prints the success flag, the
  sorted errors and warnings with positions, the per-section results, the records the analyzers
  left in the error manager, the short name and type indexes and the symbol table, with every map
  sorted. It does not print the AST or `@CONFIG`, so the `HashMap` order of `@CONFIG` does not
  matter. The output of the original code is the same on a second run, and the changed tree gives
  byte-for-byte the same output through the owned entry point and through the `Document` one. The
  comparison was repeated on the final build. The harness and its output are not delivered.
- **The two binaries were checked to be different programs.** The symbol `analyze_doc` occurs four
  times in the changed binary and not at all in the original one. This follows the earlier entry
  about a comparison of a binary with itself.
- **The corpus has no `@RAW` section,** so only the crafted sources reach the analyzer. The baseline
  was checked to contain every error and warning code the analyzer can give, under all three
  strategies, before it was relied on.
- **`tests/raw_analyzer_document.rs`:** eleven bugs were injected behind an environment switch, in
  one build and each run alone, with a control run that must pass: the document ignored by the
  orchestrator, the wrapper copying only the first block, `size` rejecting an integer, `checksum`
  expecting an integer, duplicate tags compared on their first character, the last of a repeated
  key winning, `halt` never stopping, the duplicate id error pointing at the first block, the
  emptiness check reading the owned tree, a blank id accepted, and `threads` rejecting a long. Ten
  were caught by the tests as they stood when the check began. The eleventh, a `threads` value of
  long type being rejected, was caught by nothing, so a source and two table rows for it were added
  and it is caught now.
- **The 16 tests in `raw_section_tests.rs` caught none of the eleven bugs.** They check through the
  loader whether a source is accepted, so a wrong position, a wrong message or a duplicate that is
  found for the wrong reason does not fail them.
- **What no test can catch:** the loader forgetting to call `with_document`. The result is the same
  by design, so no output differs. It was checked by reading the code, and an allocation count
  taken once more consumers have moved would show it.
- **Not changed:** `version_manager.rs` still tests `script.raw.is_empty()` on the owned tree, an
  emptiness check with nothing to gain from the arena. The imports resolver and the language server
  still call `parse`.
- **Not measured:** speed and peak memory. During stage 5 the document and its export now exist at the
  same time, where `parse` used to drop the arena inside the export. The corpus has no `@RAW`
  section, so no gain is expected on it, and the `@RAW` analyzer is the smallest of the five (311
  lines).
- **Not run:** CI on stable Rust and the bench workflow. The results of the owner's runs could not be
  read, because GitHub's API rate-limits the sandbox.

### Fixes and Problems: the `@SECURITY` and `@SCHEMA` analyzers read the Document

- **The change was checked with the same before and after harness as the `@RAW` analyzer,** extended
  with 69 sources (38 for `@SECURITY` and 31 for `@SCHEMA`, some of which mix in other sections). It now
  runs the 84 corpus files and 90 crafted sources, the crafted ones under all three strategies (354
  runs, 5,227 lines), and for every source with a `@SCHEMA` it also calls `validate_resolved` and
  prints its diagnostics. The output of the original code is the same on a second run, and the
  changed tree gives byte-for-byte the same output through the owned entry points and through the
  `Document` ones. The harness and its output are not delivered.
- **One group of crafted sources never reached the code it was meant for, and one coverage gap was
  found, both before the baseline was relied on.** A blob written as `b:("x")` is not valid base64,
  so the `@DATA` analyzer stopped those files before `@SCHEMA` ran. Separately, a value kind that the
  schema analyzer classifies only shows up in a message when it mismatches the schema, and only six
  kinds had appeared, so sources that pair each kind with `Schema.Int` were added. After that every
  kind that can appear in a mismatch message was seen, and every `SCH` and `SEC_WARN` code was seen
  under all three strategies in the recording. A value that is only known after resolution is
  accepted without a message by design, so it appears in the sources but not in a message.
- **The two binaries were checked to be different programs.** The symbol `run_owned` occurs ten times
  in the changed binary and not at all in the original one.
- **The baseline was re-recorded once from the original code** to add three sources the mutation
  checks needed. The changed files were put aside, the original ones restored, the harness rebuilt
  and run twice, and the changes put back.
- **`tests/security_analyzer_document.rs` and `tests/schema_analyzer_document.rs`:** 33 bugs were
  injected behind an environment switch, in one build and each run alone, with a control run that
  must pass. Eleven were in the `@SECURITY` path: the document ignored, the presence check reading
  the owned tree, the wrapper copying an empty section, the first instead of the last repeated key,
  the last instead of the first manual acceptance, the first instead of the last block, an exclusive
  backup range, a minimum compared with `<=`, case-sensitive names, longs accepted as integers, and a
  warning with no position. Twenty-two were in the `@SCHEMA` path, among them the document ignored
  for the schema or for the data, the wrapper dropping the data, a path walk that ignores the key, the
  last entry winning, byte length for strings, group arrays off by one, a tuple read as a blob, the
  literal winning over the annotation, qualified enum names not matching, `halt` never stopping, a
  wrong position, descriptor arguments truncated, a required null accepted, and a long truncated to
  32 bits. Thirty-one were caught by the first version of the tests.
- **Two bugs escaped, both gaps in the inputs, and tests were added for them.** A `NestedArray`
  item count ignored was caught by nothing because no parser creates that value, so a test builds
  the data by hand and runs it through both entry points. A long truncated to 32 bits before the
  range check was caught by nothing because no source held a long above `i32::MAX` against a long
  range, so a source for it was added. Both bugs are caught now.
- **The existing tests caught few of the bugs.** The 42 loader-level tests in
  `schema_section_tests.rs` caught seven of the 22 schema bugs, and the 10 parser tests in
  `security_section_tests.rs` caught none of the 11 security bugs. They check whether a source is
  accepted, or what it parses to, so a wrong position, a wrong message or a silent change of which
  duplicate wins does not fail them.
- **`SEM0002` cannot be reached from a parsed file.** The parser adds a default `@SECURITY` section
  when `@DLM` asks for an encryptor. The first plan was to pin the error with a source that has an
  encryptor and no section, and the recording showed that source analyzed without one, so the check
  is tested through a pair of a tree and a document that disagree instead.
- **What no test can catch:** the loader or the orchestrator calling the wrong entry point when both
  give the same result. Results are the same by design, so no output differs.
- **Not changed:** the `@DATA` analyzer, the `@QUICKFUNCS` analyzer and enhancer, and the resolver
  still read the owned tree. The imports resolver and the language server still call `parse`.
- **Not measured:** speed and peak memory. Stage 9 now copies the resolved `@DATA` section into an
  arena, where it read the owned tree directly before, and the corpus has no `@SCHEMA` section to
  show it. The corpus has twelve `@SECURITY` sections, and that analyzer is small.
- **Not run:** CI on stable Rust and the bench workflow, because GitHub's API rate-limits the sandbox.
  The language server, which now depends on `dixscript` by path, could not be type-checked here
  either, because Cargo 1.75 cannot build its dependencies. No existing signature changed, and the
  language server calls only constructors that are unchanged.

### Fixes and Problems: the `@DATA` analyzer reads the Document

- **The change was checked with the same before and after harness as the earlier analyzers,** with 49
  `@DATA` sources added. It now runs 84 corpus files and 138 crafted sources, the crafted ones under
  three strategies (498 runs, 7,164 lines), and a second mode analyzes 21 hand-built sections under
  three strategies (507 lines). The output of the original code is the same on a second run, and the
  changed tree gives byte-for-byte the same output through the owned entry points and through the
  `Document` ones, for both modes. The two binaries were checked to be different programs: the symbol
  `infer_type_from_value_id` occurs four times in the changed binary and not at all in the original.
- **Some of the first sources never reached the code they were meant for.** A table followed by a
  flat property is merged into the table by the parser, so `ORDERING_VIOLATION` never appeared. The
  expression values (`1 + 2`) produced no diagnostic. Blob and regex constructors with no argument or
  a non-string argument produced none either, and a source that held several constructors recorded
  only the first. The constructors were split into one source each, and what could not be reached
  from text moved into the hand-built mode. After that all 17 error codes were seen.
- **`tests/data_analyzer_document.rs`:** eighteen bugs were injected behind an environment switch, in
  one build and each run alone, with a control run that must pass: the document ignored, the presence
  check reading the owned tree, the wrapper copying an empty section, the nesting limit off by one,
  the nesting depth never counted, duplicate object keys never reported, a group array error pointing
  at the array, blob and regex checks skipped, the tuple limit off by one, a group array not counted
  as grouped data, duplicate table property names not reported, the wrong item index in the short-name
  index, constructor prefixes matched with case, tuple arguments not checked, inference switched off,
  and the enum name and value swapped. Seventeen were caught.
- **One bug could not be caught because it changes nothing.** Dropping the exemption that lets two
  objects sit together in an array is an equivalent mutant: two objects already compare equal, so the
  second condition of that check is false whenever the exemption applies.
- **The existing loader tests in `runtime_tests.rs` caught one of the eighteen bugs** (the swapped enum
  name and value). They check whether a file is accepted, so a wrong position, a wrong index entry or
  a skipped check does not fail them.
- **Not changed:** the `@QUICKFUNCS` analyzer and enhancer, the value resolver and the runtime still
  read the owned tree, and so does `version_constraints.rs`, whose `@DATA` and `@QUICKFUNCS` checks
  run as a separate stage on the exported tree. `AstVisitorBase`, which only the language server
  implements, is untouched.
- **Speed:** a timing of the harness binaries on the corpus, three runs each, in a debug build, gave
  the same time (about 28.7 seconds) for the original code, the owned entry point of the changed code
  and the `Document` path. That is not a benchmark, and it stops at semantic analysis. It shows no
  gain and no loss. Memory was not measured.
- **Not run:** CI on stable Rust and the bench workflow, because GitHub's API rate-limits the sandbox.
  The language server could not be type-checked either, because Cargo 1.75 cannot build its
  dependencies. No existing signature changed.

### Fixes and Problems: the `@QUICKFUNCS` analyzer reads the Document

- **The change was checked with the same before and after harness as the other analyzers,** extended
  with 59 `@QUICKFUNCS` sources and a mode that analyzes nine hand-built sections. The harness now also
  prints the qualified identifier resolutions. It runs 84 corpus files and 197 crafted sources (10,903
  lines) and the hand-built mode (265 lines). The output of the original code is the same on three
  runs, and the changed tree gives byte-for-byte the same output through the owned entry point and
  through the `Document` one, for both modes. The two binaries were checked to be different programs.
- **The baseline was not deterministic at first,** for two reasons that belong to the original
  analyzer: some suggestions list names in hash order, and the cycle detector starts a reported cycle
  from a different function on each run. Both are normalized in the harness and in the tests. They
  were found by running the baseline twice and then three times, not by reading the code.
- **Coverage:** 79 of 83 codes are reached. Three cannot be (see the analyzer section). The first set of
  sources reached 49, and the rest came from sources written to the code's conditions and from
  hand-built input for the checks the parser prevents.
- **The sensitivity of the tests was checked afterwards, and the first 13 tests were not sensitive
  enough.** 122 bugs were injected behind an environment variable into `quickfuncs_section_analyzer.rs`,
  `call_collector.rs`, `cycle_detector.rs` and `general_semantics_analyzer.rs` (one build, each bug run
  alone, a control run that passed, the mutated files confirmed to differ from the clean ones and
  restored and compared byte for byte afterwards). They moved each limit by one in both directions,
  changed the depth budget, skipped each kind of node in the call collector and in the unused variable
  collector, dropped each local scope rule, emptied each owned wrapper, ignored the document in the
  orchestrator and forced two of its branches. 85 of the 122 survived the first 13 tests. A second
  sweep suppressed each of the 83 codes one at a time: 80 were noticed and the three that were not
  are the three that cannot be reached.
- **The 85 survivors showed what the recording did not pin:** only the first size past each limit
  was tested, never the largest accepted size; the call graph's undefined callee records (written to
  the error manager, not to the result) were compared only for cycles; no source used a variable
  only inside a ternary, a switch, an index or a lambda; the owned wrappers of the call graph tools
  were never called; and the expression depth budget was tested at 100 and 130 levels, which are
  both far from its edge. Eighteen tests close these. With them, 114 of the 122 bugs are noticed.
- **The eight that remain cannot change an output, or no input was found that does.** The `.min(500)`
  cap of the depth budget (a body is limited to 1000 statements, so the budget stays at 200 or below),
  the statement nesting check against the depth budget (the cap of 50 stops first) and the
  `is_success` flag set after the cycle check (overwritten by the error count one line later) are
  equivalent, five bugs in all. Treating a parameter name as a reference in the unused variable
  collector is equivalent, because a variable with a parameter's name is refused with `QFUNC069`
  before it is registered. Leaving the element type of a typed array or tuple parameter out of the
  scope tracker changes nothing that was found: the type inference visitor finds the element type
  from the parameter's own type when no hint is given. This last one is not proven equivalent.
- **Found while writing the tests, not changed:** the method chain depth counts the calls and
  property accesses below the last call, so a chain of 12 calls has a depth of 10 and 13 is the first
  to be refused; `QFUNC074` cannot be reached from text because a parenthesized expression is
  parsed to its content, so the depth tests use hand-built sections; and a cycle sets the flag in
  the result for a moment but is reported only to the error manager, so a source with only a cycle
  gives a successful analysis result.
- **Not done in this drop:** the new tests were written against the code as it is now, with each
  assertion checked on the clean build and on the mutated one; they were not run through the
  original code from before the move. The enhancer (`quickfuncs_ast_enhancer.rs`,
  `qualified_identifier_resolver.rs`, `general_ast_enhancer.rs`) still read and rewrote the owned
  tree in that drop (they moved in the next one, below), and the owned `TypeInferenceVisitor` has not
  become a wrapper yet.

### Fixes and Problems: the `@QUICKFUNCS` enhancer reads the Document

- **What moved.** The enhancer (`quickfuncs_ast_enhancer.rs`), the qualified identifier resolver and
  `GeneralAstEnhancer` now work through the arena, and the loader keeps the `Document` until after
  stage 6. This is the first stage that builds new nodes rather than reading them: an arena is
  append only, so the enhancer allocates the nodes that change and re-points their parents. The
  enhanced section is still copied out into the owned tree, because the value resolver reads that.
- **How it was checked against the original.** A throwaway harness ran the original owned enhancer
  over the 84 corpus files and 59 crafted sources under two error strategies (202 runs, each with and
  without a semantic result) and over ten hand-built sections in three modes, and printed the debug and
  display text of the enhanced section, the counts, the section info and the log text. The same
  harness, run after the change through the owned entry point and through the document, printed the
  same text byte for byte, three runs of the original agreeing with each other once the one value that
  depends on the clock (the default of a timestamp parameter) was masked. The two binaries were
  checked to be different programs.
- **Bugs were injected afterwards, and the first tests missed some.** 94 bugs were put behind an
  environment variable into the resolver, the enhancer and `GeneralAstEnhancer` (skipping each child,
  swapping name parts, flipping the key, breaking each branch of the fallback, forcing allocation,
  dropping defaults, ignoring the document), each run alone against a control that passed. 87 were
  noticed by the first 12 tests. The seven that were not showed three gaps: nothing checked that
  unchanged switch cases, object properties and values are shared, nothing put a qualified identifier
  among the arguments of a call the resolver rebuilds, and nothing read the section info. Three tests
  close them, and 93 of the 94 are now noticed. The one left, always building the instance of a
  two part method call as a property chain, cannot change anything, because a chain of one name is that
  name.
- **Found while doing it, not changed.** The default of a date parameter is the date of the run, so a
  file's enhanced section differs from one day to the next. A qualified identifier inside a cast, a
  built-in or static function call, a plain function call, a nested array, a range or a quick function
  call written as a value is not resolved, which the recorded output depends on.
- **Not done in this drop.** CI on stable Rust has not been run. The owned tree is still cloned and
  the enhanced section still copied out of the arena, so there is no saving yet; speed and peak
  memory were not measured. The owned `TypeInferenceVisitor` entry points became wrappers in the next drop (see `arena-ast.md`), the
  orchestrator read `@ENUMS`, `@DLM` and `@IMPORTS` through the owned tree in that drop (it reads them from the document since the one after the next, see below), and the language
  server still calls the owned entry points.

### Fixes and Problems: the orchestrator reads `@IMPORTS`, `@ENUMS` and `@DLM` from the Document

- **What changed.** The five places in `general_semantics_analyzer.rs` that read these sections through
  the owned tree now read them through the tree that is read, with three helpers. Nothing else in the
  library changed.
- **How it was checked against the previous code.** A throwaway harness printed the whole semantic
  result (errors with ids, types, sections, messages and positions, warnings, every section result,
  the enums, functions, namespaces and data variables of the symbol table) for the 84 corpus files and
  75 crafted sources (16 of them new, for enums, `@DLM` and imports), through the owned path and through
  the document, with the default features and with the features switched to `data` only after parsing.
  The four outputs after the change are identical to the ones from before it, byte for byte; before
  the change the two paths were already identical to each other. With the features off the run reaches
  the orchestrator's own feature errors (49 for `@ENUMS`, 25 for `@IMPORTS`).
- **One existing test changed, on purpose.** The third case of
  `a_missing_section_is_looked_up_in_the_attached_document` in `security_analyzer_document.rs` gave the
  analyzer an owned tree with an encryptor and a document with no `@DLM`, and expected the requirement
  for `@SECURITY` to come from the owned tree. Under the rule that the tree that is read decides, a
  document with no `@DLM` asks for nothing, so the case now uses a document with the encryptor and no
  `@SECURITY` section (which still reports `SEM0002`), and a new assertion pins the other reading. No
  file the loader produces is affected, because its tree is exported from its document.
- **Bugs were injected afterwards.** Eight bugs reverted each read to the owned tree, one at a time
  (each helper, the two imports phases, the enums phase, the `@DLM` phase, the encryptor requirement),
  and all eight are noticed by the seven new tests.
- **Not done in this drop.** The value resolver, the runtime, the DLM auditor and the binary packer
  still read the owned types, as do `version_constraints` and `version_manager` (`ImportsResolver` moved in the next drop);
  the owned export therefore stays. CI on stable Rust has not been run.

### Fixes and Problems: `ImportsResolver` parses imported files to a Document

- **What changed.** `imports_resolver.rs` only: an imported file is parsed with `parse_document`, and
  the semantic analyzer and the enhancer are given the document. The public entry points keep their
  signatures; `resolve_imports`, which takes trees the caller parsed, still takes the owned path.
- **How it was checked against the previous code.** A throwaway harness printed, for the 84 corpus
  files (17 of which import) and 16 crafted files, the whole semantic result of the main file, every
  imported namespace in full (each function's signature and enhanced tree, the enums and the local
  imports) and the error manager's imports errors, through the owned path and through the document
  path. The four outputs after the change are identical to the ones before it, byte for byte. The
  crafted files reach a success, a diamond, a nested chain, an empty file, a missing file, a parse
  failure, a semantic failure, a self import, a mix of good and bad imports and a scoped function.
- **No bug injection was done, and none would show anything.** The document and the owned tree of
  an imported file agree, so a bug that made the resolver ignore the document would give the same
  output; the property worth testing is that the output is the original's, which the recording does.
- **The cost did not change measurably** (about 0.2% fewer instructions on the chemistry chain).
- **Found while doing it, not changed.** The resolver attaches the config section to the exported
  tree, which `parse_document` already did; the line is kept so the result stays byte for byte the
  same. Cloud imports were exercised by the corpus only as far as they go without a network.
- **Not done in this drop.** The extraction of functions and enums still reads the exported owned
  tree, the owned export therefore stays, and `version_constraints` and `version_manager` still read
  the owned tree. CI on stable Rust has not been run.

### Fixes and Problems: `VersionConstraints` reads the Document, and what was dead in it is gone

- **What changed.** `version_constraints.rs`, `version_manager.rs` and the signature check in
  `type_system_manager.rs`, plus one call in the orchestrator and the three callers of the removed
  `get_current_version`. The list of what was removed is under the modules heading.
- **How it was checked against the original.** A throwaway harness printed the whole `ValidationResult`
  of the original `validate_script` for the 84 corpus files and 75 crafted sources under 24 config
  variants (3,724 lines), and for six hand-built scripts under the same variants (144 lines), under
  language version 1.0.0 and under 2.0.0. After the change the owned form and the document form both
  print the same lines, byte for byte, once the two removed fields, which were always empty, are taken
  out of the original's text. The semantic output of the whole pipeline for the corpus and the 16 crafted
  import files is also identical to the one from before, except for today's date in the default of a date
  parameter, which follows the clock.
- **25 bugs were injected afterwards and all 25 are noticed.** They broke each branch of both data scans,
  both signature checks, the section gates, the section list, the presence tests of the two forms, the
  orchestrator's choice of tree and the feature lookup.
- **Found while doing it, not changed.** The version phase reports a section that needs a feature, and the
  analyzer's own phases report it again as a feature error. The parser also refuses such a section before
  analysis, so the version phase's feature gates are only reached with a config changed after parsing, as
  the tests do. `ForwardCompatibilityManager::handle_unknown_element` has no caller now that
  `VersionConstraints` does not call it; it is public and was left alone. `TypeSystemManager::validate_parameter`
  has no caller either and was left alone, as it was outside these files.
- **Not done in this drop.** The owned `validate_script` has no wrapper over the arena form, on purpose;
  the language server uses it. The owned export, the value resolver, the runtime, the DLM auditor and
  the binary packer remain. CI on stable Rust has not been run.

### Fixes and Problems: value resolution phase 1 (enum pre-resolution) reads the Document

- **What changed.** `value_resolver.rs` (phase 1 and its owned walker), the new `enum_resolution.rs`,
  `ValueResolution/mod.rs` and the loader. The owned walker (six functions, about 890 lines) is
  replaced by an arena walk of about 510 lines with its docs, and `ValueResolver::with_document` is
  new. Three private functions nothing called, `resolve_call_arguments`, `resolve_expr_to_dix` and
  `resolve_value_to_dix` (about 240 lines), were removed. Library warnings went from 123 to 120 and
  none comes from these files.
- **How it was checked against the original.** A throwaway harness ran the loader's stages up to the
  value resolver, with a temporary hook that stops the resolver after phase 1 and prints the whole
  tree, in the original and in the changed code. It ran the 84 corpus files and 15 crafted files (13
  sources and two import libraries), carrying on after semantic errors so the resolver's own error
  paths were reached, and 30 hand-built data sections against two bases. The output was identical
  byte for byte in the three ways the code can be reached (document attached, scratch arena, and the
  owned path of the language server), with debug logging off, regular and verbose. With the hook off
  and the whole resolver running, 92 of the 99 files are identical (74 byte for byte, 18 once the
  order of object properties that function results carry, a hash map, is fixed). The other seven
  differ from run to run in the original too: they use a clock, random or GUID builtin or list enum
  names in hash order, so phase 1 is what was compared for them.
- **81 bugs were injected afterwards and all 81 are noticed.** The first round caught 79. The two that
  survived showed what the inputs lacked: an owned tree with no data and a document whose data has
  nothing to resolve, and an expression that wraps a value whose contents change. Both inputs were
  added and the recording was made again from the original. The bugs break each expression and value
  arm, every count, the nested array rule, the list walker (prefix, suffix, sharing), table, group and
  object entries, the choice between the document and the owned tree, the two exports, the merge into
  `@ENUMS` and all error messages and locations. One of them (the merge's sort) depends on hash order
  and was caught in 12 runs of 12. Two things were not injected because they cannot be seen: the
  merge's check for an enum already merged, which only matters if `resolve` ran twice and it consumes
  the resolver, and the loader passing the document, which changes allocation and not the result.
- **Measured, not assumed.** Callgrind, debug build, the whole pipeline for one file, original against
  changed: `EnumUsage.mdix` 36.74M against 36.49M instructions (0.7 percent fewer), `BigBoy.mdix`
  82.78M against 82.50M (0.3), `Unholy.mdix` 487.7M against 466.3M (4.4), `basic/a_test.mdix`, which
  has no enums, 24.21M against 23.84M (1.5) and `elements_database.mdix` 2,574M against 2,533M (1.6).
  The gain is from data that no longer is rebuilt or exported when nothing changed. Release builds,
  wall-clock time and peak memory were not measured. The document now lives through stage 7, so
  its peak may be higher.
- **Found while doing it, not changed.** An enum used only inside an expression is checked and
  resolved but not recorded, so it is not merged into `@ENUMS`; only the dotted value form is. That
  is how it was and it is pinned. The merge into `@ENUMS` and the order of a merged enum's fields
  between equal values follow hash order. `ValueResolutionResult::original_ast` was still a clone of
  the whole tree that nothing read (removed with phase 4). The `@DATA` grammar has no arithmetic, conditional or
  interpolation, so most expression arms of phase 1 can only be reached with a hand-built tree.
- **Not done in this drop.** Phases 2 to 5 of the resolver (the call finder, the interpreter, the
  remaining identifiers and the result) still read and rewrite the owned tree, and the document's
  `@ENUMS` is left as it was. The runtime, the DLM auditor, the binary packer, the language server
  (which has not been type-checked here) and the sibling crates remain. CI on stable Rust has not
  been run.

### Fixes and Problems: value resolution phases 2 and 3 (data context and call finder) read the Document

- **What changed.** `value_resolver.rs` (phases 2 and 3, and a private `DataSource` that phases 1 to
  3 read from), the new `data_context.rs`, `ast_walker.rs` (rewritten over the arena, `find_all_in`
  added, `find_all` kept as a wrapper) and `ValueResolution/mod.rs`. `ValueResolver::with_document`
  now covers phases 1 to 3, and without a document the owned data is copied into a scratch arena
  once for all three. Removed: the owned `try_value_to_dix` (about 110 lines), the clone of the
  whole entries vector in the alias pass, a second `HashMap` rebuild in the object conversion, a
  `clear_scope_variables` call that the reset at the start of each entry made redundant, and a
  duplicate `BitwiseOp` match arm. Library warnings went from 120 to 119 and none comes from these
  files.
- **How it was checked against the original.** The throwaway harness of the previous drop was
  extended with a hook that stops the resolver after phase 3 and prints the sorted data context
  and every found call in full, in the original and in the changed code. It ran the 84 corpus
  files and 22 crafted files (18 sources and four copies of import libraries), carrying on after
  semantic errors, and the 30 hand-built sections of the previous drop plus 12 new ones for these
  phases, each against two bases. The output was identical byte for byte through the three ways
  the code can be reached (document attached, scratch arena, and the owned path of the language
  server), with debug logging off, regular and verbose. With the hook off and the whole resolver
  running, 99 of the 106 files are identical (81 byte for byte and 18 once the order of object
  properties that function results carry, a hash map, is fixed); the other seven differ from run to
  run in the original too, and phases 2 and 3 are what was compared for them.
- **85 bugs were injected afterwards and 83 are noticed.** The first round caught 71 of 86. Of the 15
  that survived, 12 were gaps in the inputs: an alias in the first entry, chains inside a table and a
  group, decoy keys that only end like a name, an alias that names a full key, and the log lines of
  the alias passes, the count and the call finder's verbose output. Those inputs and a test of the
  log were added and the recording made again from the original. One survivor was a call that the
  reset at the start of each entry makes redundant, and it was removed. The two that remain are
  equivalent: an exit from a table's or a group's scope that is skipped cannot be seen, because the
  next entry starts from the root.
- **Measured, not assumed.** Callgrind, debug build, the whole pipeline for one file, V1 against
  V2: `EnumUsage.mdix` 36.48M against 36.32M instructions (0.4 percent fewer), `BigBoy.mdix`
  82.52M against 82.37M (0.2), `Unholy.mdix` 466.3M against 463.8M (0.5), `basic/a_test.mdix`
  23.85M against 23.71M (0.6) and `elements_database.mdix` 2,533M against 2,515M (0.7). On that
  last file phase 2 went from 104.6M to 81.7M (22 percent fewer; the alias pass 65.9M to 42.2M) and
  phase 3 from 165.5M to 170.1M (3 percent more: copying a call's arguments out of the arena costs a
  little more than cloning owned ones). The gain is from the alias pass no longer copying the data
  section. Release builds, wall-clock time and peak memory were not measured.
- **Found while doing it, not changed.** `ScopeTracker::clear_scope_variables` has no caller now but
  is public and stays. The text of the call finder's per-entry log lines and the context dump are
  in hash order for objects. A value that does not parse as a date or timestamp becomes the time
  of the run, so the context is not reproducible for such a source.
- **Not done in this drop.** The write-back of results and phase 5 still read and rewrite the owned
  tree, and the interpreter (about 2,800 lines, 14.7 percent of the pipeline on the largest file)
  still takes owned arguments and owned function bodies. The runtime, the DLM auditor, the binary
  packer, the language server (not type-checked here) and the sibling crates remain. CI on stable
  Rust has not been run.

### Fixes and Problems: value resolution phase 4 (write-back of results) writes into the arena

- **What changed.** The new `write_back.rs` (the index of call positions, the path and search
  helpers, the rewrite that allocates along a path, and the conversion of a runtime value to an AST
  node), `value_resolver.rs` (phase 4 calls it; the owned write-back is gone), `supporting_classes.rs`
  (`original_ast` removed from `ValueResolutionResult`) and `ValueResolution/mod.rs`. With a document
  attached the results go to the document's data, and the owned data section is replaced by an
  export of it only when a result was written. Removed: the owned write-back (250 lines, nine private
  functions, `value_resolver.rs` went from 1,667 lines to 1,428) and the clone of the whole AST that
  `resolve()` took for `original_ast`. `supporting_classes.rs` and `mod.rs` had no NOTICE header or
  section and now have both. Library warnings stay at 119 and rustdoc at 32, none from these files.
- **How it was checked against the original.** The throwaway harness ran 137 inputs (all 84 corpus
  files, the crafted sources and hand-built sections of the earlier drops, ten new crafted sources
  and 23 new hand-built sections; two more were added afterwards, for bugs the first round found, and
  are pinned by the recording made from the original) through the four ways the code can be reached (document attached or
  not, each with debug logging off and verbose), 548 outputs, before and after, each twice. A hook that
  prints a hash of the owned data tree after phase 4 and after phase 5 was applied to both builds.
  After the text of the output is normalized (colour codes, clock times, durations, and the order of
  the properties of objects that function results carry, which is a hash map) 520 of the 548 outputs
  are identical to the unchanged code. The other 28 are seven files (`FullFunctionTest`,
  `datetime_static_test`, `enum_static_test`, `guid_static_test`, `object_builtins_test`,
  `random_static_test`, `FullDataTestWithFunc`) that differ from run to run in the unchanged code too.
  For them the tree shape and node kinds were compared with the scalar values masked: 12 outputs are
  equal in all four runs, 8 are equal in shape, 6 of the 8 verbose logs are equal in the sequence of
  messages, and the two verbose logs of `random_static_test` cannot be compared because a random
  value picks the branch that runs. All 456 snapshot labels whose hash is stable between two runs of
  the unchanged code are identical after the change, and the full text of the 64 whose hash is not
  (16 inputs, objects sorted) is identical too.
- **51 bugs were injected afterwards and all 51 are noticed.** The first round caught 37. Of the 14
  that survived, three (a wrong path in the index or in the walk to a slot) are invisible in the
  result because a mismatched path makes the search run, and only the unit tests of the path see
  them; one accepted a slot without checking its position, which needed a stale path that still
  leads to a node (an array result); seven made the fallback search skip a kind of place, which needed
  a case that falls back into each kind; two exported the owned data when nothing was written, which
  is visible only when the owned tree and the document disagree; and one converted a null result
  wrongly, which needed a function that returns null. Those inputs, two tests with disagreeing trees
  and four unit tests were added, the recording and shapes were made again from the original, and a
  second round noticed all 51. There are no equivalent mutants left.
- **Measured on this half alone, and not a gain.** Callgrind, debug build, one run of the harness (prepare
  and resolve) per file, the original against this drop, instructions: `basic/EnumUsage.mdix` 35.12M
  against 34.95M (0.5 percent fewer), `BigBoy.mdix` 76.49M against 77.47M (1.3 percent more),
  `Unholy.mdix` 424.21M against 424.21M (level), `basic/a_test.mdix` 10.42M against 10.49M (0.6
  more), `elements_database.mdix` 2,047M against 2,059M (0.6 more), and the same file through the
  owned entry point 2,072M against 2,084M (0.6 more). The numbers are not comparable with the earlier
  drops' because the harness is different. On the largest file `export_data` rose from 44.3M to 72.3M
  inclusive, which is the export after phase 4, while the clones of the owned tree that the removed
  `original_ast` caused saved less (`Value::clone` 74.3M to 64.7M). The export existed only because
  phase 5 and the result still read the owned tree; the next subsection removes it, and the figures
  of the two halves together are there. Release builds, wall-clock time and peak memory were not
  measured.
- **A change to an existing test.** `phases_two_and_three_allocate_nothing_in_the_document` compared
  the document's arena before and after a whole run. The run now adds the write-back's nodes, so it
  requires exactly those (the three results and the copy of the array that holds the second) and
  still shows that phases 2 and 3 add none.
- **Found while doing it, not changed.** A position that more than one node has makes a result land
  on the first of them, and a second call with the same position writes over the first one's result;
  both are how it always behaved and are pinned. A document and an owned tree that disagree now give
  their results to the document's data, where before they went to the owned tree by position; the
  loader never produces that, and the two tests that cover the quiet cases also pass on the original.
  `ResolutionRecord.arguments` still builds a `Debug` string per argument for every call and nothing
  reads it (removed in the last subsection).
- **Not done in this half.** Phase 5 (the remaining identifiers) still read and rewrote the owned
  tree, so the owned export after phase 4 stayed; it moves in the next subsection.

### Fixes and Problems: value resolution phase 5 (remaining identifiers) on the arena

- **What changed.** The new `identifier_resolution.rs` (one pass of phase 5 over the arena data
  section), `value_resolver.rs` (the loop that keeps the context in step between passes calls it; the
  owned phase 5 is gone, 334 lines; the exports after phase 1 and after phase 4 are replaced by one,
  `sync_owned_data`, before the result is built, driven by a `data_changed` flag; the file is 1,157
  lines, down from 1,428 at the end of the previous subsection and 1,667 at the start) and
  `ValueResolution/mod.rs`. Four imports the removal left unused are gone. Library warnings stay at
  119 and rustdoc at 32.
- **How it was checked against the previous drop.** The harness ran 140 inputs (the 137 of the
  previous subsection and three hand-built sections added for it) through the four ways the code can
  be reached, 560 outputs, with the hooked previous drop and this one, each twice. After the same
  normalization 532 outputs are identical. The other 28 are the same seven files that differ from
  run to run in the unchanged code: 12 outputs are equal in all four runs, 8 are equal in tree shape
  with scalar values masked, 6 of the 8 verbose logs are equal in the sequence of messages, and the
  two verbose logs of `random_static_test` differ between runs of the same binary because a random
  value picks the branch. All 468 snapshot labels with a stable hash are identical after phase 4 and
  after phase 5 (896 snapshots), and the full text of the 64 whose hash is not (16 inputs, objects
  sorted) is identical (128 snapshots). The tables the permanent tests compare against were produced
  by running the code of origin before the migration, as before; eight of the twelve tests in
  `value_resolver_writeback_document.rs` pass there, and the four that read the document's arena do
  not.
- **40 bug switches were injected afterwards and all 40 are noticed.** The first round caught 39. The
  survivor made every property of a table after the first take the first property's name in its
  path, which needed a table with two identifier properties whose paths other entries name; `p_paths`
  now has one. Two bugs (the choice between the document and an owned tree without data, and the flag
  set by phase 1) are noticed only by the tests of earlier drops.
- **Measured, and a gain.** Callgrind, debug build, one run of the harness (prepare and resolve) per
  file, instructions, the code before this migration against the previous half against this one:
  `basic/EnumUsage.mdix` 35.06M, 34.89M, 34.17M (2.6 percent fewer than before the migration),
  `BigBoy.mdix` 76.50M, 77.47M, 69.01M (9.8 fewer), `Unholy.mdix` 424.29M, 424.20M, 396.58M (6.5
  fewer), `basic/a_test.mdix` 10.42M, 10.48M, 10.19M (2.3 fewer), `elements_database.mdix` 2,046.8M,
  2,059.5M, 1,902.7M (7.0 fewer) and the same file through the owned entry point 2,072.0M, 2,084.1M,
  1,928.6M (6.9 fewer). The same binary measured twice differs by up to 0.2 percent. On the largest
  file the owned phase 5 cost about 146M inclusive, nearly all of it a formatted path string and a
  clone of an entry for every node visited; `resolve_pass` costs about 16M. The one export at the end
  costs 52M against 44M for the export after phase 1 that it replaces. Release builds, wall-clock time
  and peak memory were not measured.
- **Found while doing it, not changed.** From source text phase 5 resolves nothing: an identifier in
  `@DATA` is a bare name, the context is keyed by full paths, and `DATA.x` in a source parses as an
  enum access. Of the 140 inputs it changed the tree in six, all hand-built (`p_ids`, `p_chain`,
  `p_paths`, `p_types`, `p_literals` and `hand_alias_forms`); no corpus file has an identifier it can
  resolve. The phase is kept exactly as it was, with its passes and its log lines. A document and an
  owned tree that disagree now give phase 5 the document's data (the loader never produces that; the
  test `phase_five_reads_and_rewrites_the_document` fails on the original). The call list still carries owned
  argument expressions and `ResolutionRecord.arguments` still builds a `Debug` string per argument
  (removed in the last subsection).
- **Not done in this drop.** The interpreter (14.8 percent of the largest file's pipeline when it was
  last measured), the
  runtime, the DLM auditor, the binary packer, the language server (not type-checked here, but it
  reads only `resolved_ast` and calls `ValueResolver::new` with the same signature) and the sibling
  crates still read the owned tree, and the owned data section is still exported once at the end of
  value resolution. Stage 9 still copies the resolved `@DATA` into an arena, although the document now
  holds it; the loader drops the document after stage 7. CI on stable Rust has not been run.

### Fixes and Problems: `ResolutionRecord.arguments` removed

- **What it was.** `ResolutionRecord`, one entry of `ValueResolutionResult::resolution_history`
  for each call attempt, had a public `arguments: Vec<String>` that held `format!("{:?}", a)` of
  every argument expression of the call, written in both places the record is built (a call that
  succeeded and one that failed). The record's `Display` does not print it, no other crate in the
  workspace (`mdix-lsp`, the wasm, python, ffi, java and lua crates) mentions the history, and the only
  readers were two test helpers of this repository that printed it into a fingerprint. It was built
  for every call even with debugging off.
- **What changed.** The field and the two blocks that built the strings are removed from
  `supporting_classes.rs` and `value_resolver.rs`: 16 lines deleted and none added. Library warnings
  stay at 119. It is a public field, so it is listed under Removed for 2.0.0.
- **The tests.** The history formatter of `value_resolver_context_document.rs` and of
  `value_resolver_writeback_document.rs` no longer prints the arguments, which changes the text that
  `RECORDING` and `HAND_RECORDING` (the first file) and `RECORDING` (the second) hash. Those three
  tables were made again by running the unchanged code of origin with the new formatter (two runs
  identical), and both files pass on that code and on the new code. `CONTEXT_RECORDING` and
  `WALK_RECORDING`, which do not hash the history, came out identical to the tables already in the file,
  which is the check that nothing else moved.
- **How it was checked.** The harness ran 140 inputs through the four ways the code can be reached,
  560 outputs, with the code of origin and the new code, each twice, the history lines printed without
  the arguments on both sides. After the same normalization 533 outputs are identical; the other 27 are
  the seven files that differ from run to run in the unchanged code (the 12 outputs of three of them
  are equal in all four runs, the 8 quiet outputs of the other four are equal in shape, 6 of their 8
  verbose logs are equal in the sequence of messages, and the two verbose logs of `random_static_test`
  differ between runs of the same binary). There are no injected bugs for this drop because it adds no
  logic; the compiler, the whole suite and the harness are the checks.
- **Measured.** Callgrind, debug build, one run of the harness (prepare and resolve) per file, the
  code of origin against the new code, with the same harness on both sides, instructions:
  `basic/EnumUsage.mdix` 34.17M against 34.16M, `BigBoy.mdix` 61.63M against 59.13M (4.1 percent
  fewer), `Unholy.mdix` 335.73M against 320.32M (4.6 fewer), `basic/a_test.mdix` 10.15M against 10.14M,
  `elements_database.mdix` 1,596.7M against 1,506.7M (5.6 fewer), the same file through the owned
  entry point 1,621.9M against 1,532.1M (5.5 fewer), and a generated input of 500 calls with lambdas
  375.7M against 371.7M (1.1 fewer). The figure of about 3.6 percent noted earlier for the strings was
  an estimate from a profile. These absolute numbers are lower than those of the two previous
  subsections because the harness itself no longer formats the strings; the earlier comparisons had the
  same shared cost on both sides, so their ratios stand, a little diluted. Release builds, wall-clock
  time and peak memory were not measured.
- **Not done in this drop.** The interpreter and the arena version of lambdas (see the next drop),
  the runtime, the DLM auditor, the binary packer, the language server and the sibling crates.

### Fixes and Problems: the lambda registry shares its entries

- **What it was.** The interpreter keeps every lambda it creates in `lambda_registry`, and a lambda
  value is only the key (`__lam_N`). Each invocation, each argument that is a lambda and each
  `let g = f` read the entry with `.get(key).cloned()`, a deep copy of the `LambdaAst` (parameter
  names, body expression, statements and captured variables), and dropped it afterwards.
- **What changed.** The registry holds `Rc<LambdaAst>`, so those copies are pointer copies. Two lines
  of code changed in `function_interpreter.rs` (the field type and the one insert), plus a comment on
  the field. Nothing writes to an entry after it is inserted, so the sharing cannot be seen from a
  script. The file also got its NOTICE header and a section in this document, which it had not had.
  The interpreter was not `Send` before (it holds the `Rc<RefCell<..>>` data context) and is not now.
- **How it was checked.** A new crafted source in `value_resolver_writeback_document.rs`,
  `w11_lambdas`, has fourteen calls using plain, typed, block-bodied, passed, returned, closed-over,
  nested and repeated lambdas; its outcome is in `RECORDING`, which was made by running the code before
  the change (two runs identical) and passes before and after. The harness ran 141 inputs through the
  four ways the code can be reached, 564 outputs, before and after, each twice: 536 are identical and
  the other 28 are the seven files that differ from run to run in the unchanged code (the corpus
  file with lambdas, `FullFunctionTest`, is one of them; its 4 outputs are equal in all four runs in
  structure). The three generated lambda inputs below and the new source, 16 outputs in all, are
  byte-identical before and after, 187 million characters for the large one.
  There are no injected bugs because the change adds no logic.
- **Measured.** Callgrind, debug build, one run of the harness (prepare and resolve), before against
  after, instructions. Generated inputs of 20, 500 and 3,000 calls whose lambda bodies have 1, 5 and
  20 statements and are called 1, 3 and 5 times per call: 12.97M against 12.68M (2.3 percent fewer),
  371.7M against 302.1M (18.7 fewer) and 9,018M against 6,396M (29.1 fewer). The new source
  `w11_lambdas` 19.20M against 18.73M (2.5 fewer), `FullFunctionTest.mdix`, the one corpus file with
  lambdas, 181.7M against 180.8M (0.5 fewer), and `elements_database.mdix`, which has none, 1,506.6M
  against 1,506.6M (unchanged, as it should be). Before the change the clone of the entry was 1.2, 11.2
  and 18.4 percent of the pipeline on the three generated inputs. The generated inputs are synthetic:
  the corpus uses lambdas only in one file and never with a higher-order builtin. Release builds,
  wall-clock time and peak memory were not measured.
- **What is left.** Walking the body of a lambda is still over the owned tree. The arena version of
  the interpreter and of the lambda handles is the next drop, and these figures are the baseline it
  has to beat on the same three inputs.

### Fixes and Problems: quickfunction execution (the interpreter of phase 4) works on the arena

- **What it was.** The interpreter walked owned trees. For every call it took a deep copy of the
  function (`QuickFunction::clone`, dropped afterwards: 39.2M and 19.6M instructions, 3.9 percent of
  the pipeline on the largest corpus file, `elements_database.mdix`, whose 2,596 calls are all calls
  of imported functions through the alias `builders`). The call finder copied each call's arguments
  out of the arena, and the resolver turned every evaluated argument into a literal node for the
  interpreter to evaluate again. The imported-call path also cast a namespace reference through a
  raw pointer to get past a borrow.
- **What changed.** `function_interpreter.rs` was rewritten over the arena: 3,024 lines and 58
  functions, no `unsafe`. Every function takes the arena as a parameter; `evaluate_expression`,
  `execute_statement` and the conversions match on `ExprNode`, `StmtNode` and `ValueNode`; a lambda
  is three handles and its captured variables; a method call on a bare name passes an
  `InstanceSource` instead of building a temporary node. `register_functions` copies the functions
  it can call into the arena once, `execute_data_call` runs a call found in `@DATA`, and `execute`
  takes evaluated arguments (`CallArgs`, `Wrap`). `value_resolver.rs` registers the functions when
  phase 3 found a call, calls the interpreter with the arena, and checks dependencies over the
  argument nodes. `FunctionCallInfo.arguments` is an `ExprList`, so `ast_walker.rs` copies nothing
  out of the arena and `find_all` returns its scratch arena with the calls. `execution_context.rs`
  got `with_capacity` and its NOTICE and section, `document.rs` got `DocQuickFunction::from_owned`,
  and `FunctionRegistry` and `convert_dix_value_to_value` left the public API.
- **Two things in the plan were wrong.** The plan was to read the local functions from
  `Document.quick_functions`. The enhancer (`general_ast_enhancer.rs`) exports its enhanced section
  to the owned tree and does not store it back, so the document holds the functions as they
  parsed, before enhancement; an interpreter reading them would have run different bodies. The
  local functions are copied from the owned enhanced tree instead (all of the registration costs
  1.28M instructions on the largest file, 0.09 percent). Storing the enhanced section back in the
  document would avoid that copy and is left for when the owned tree goes. The plan also removed
  `ValueResolver::convert_dix_value_to_value` outright; `write_back.rs` uses it as the oracle in a
  unit test of the arena conversion, so it moved into that test module instead.
- **Imported functions.** All 2,596 calls of the largest corpus file are imported calls, so their
  cost decided the design. Reading the lookup code showed that only top-level namespaces are ever
  called into: a body looks a namespace up with no current namespace, and the imports of an imported
  file are used for enums only. The functions of those namespaces are copied into the document's arena
  at the start of phase 4 (option B). The alternative, a second private arena for imported bodies,
  would have kept the document's arena clean at the price of a choice between two arenas on every
  node read and a home tag on every function and lambda (a lambda defined in the main file can be
  passed into an imported function). Option B has no such cost; its price is that the tests that
  count what the write-back allocates have to leave the copied functions out, which they do through
  `sizes_with_functions` (the same `register_functions` call on a copy of the arena).
- **Behaviour kept on purpose.** An argument still goes through the conversion to a literal and back:
  a blob and a regex are rebuilt and can fail, a date and a timestamp are parsed again, a tuple from
  `@DATA` stays a tuple (cut to six items) and one passed between quickfunctions becomes an array, an
  object is rebuilt in a new map, and an argument error carries the call's position. A name is looked
  up as a lambda before a variable and before a function, the first function of a name wins, and a
  lambda created inside a call stays in the registry for the whole resolve. All of that is in
  `w11_lambdas` and `w12_crossing`, which were recorded from the code before the change.
- **How it was checked.** The unchanged code and the port were run on 122 inputs (the 84 corpus
  files, and the 12 crafted sources and 26 hand-built sections the write-back test had then) four
  ways each (document or owned tree, quiet or verbose), two runs of each build, and everything
  they produce (verdict, errors, resolved tree, history, log) was compared after masking the
  time of the run, durations and the order of hash-ordered objects. Two runs of the unchanged code
  agree on 464 of the 488 outputs; the unchanged code against the port agrees on 466 and 467 in the
  two pairings. The outputs that differ are always the same six files (`FullFunctionTest`,
  `datetime_static_test`, `enum_static_test`, `guid_static_test`, `random_static_test`,
  `FullDataTestWithFunc`), which also differ between two runs of the unchanged code (a clock, a random
  number or a GUID); on them the port agrees as closely as two unchanged runs do, at the strongest of
  three levels (digits masked, scalar values masked, the sequence of log tags). The recordings of the
  write-back and context tests, which the original produced, are required of the port through
  every entry point. The comparison above ran before `w13_edges`, `w14_failures` and the dependency
  sections existed, so those are covered by the recordings only. Bug injection: 34 single changes
  behind an environment switch in the interpreter, the resolver and `document.rs`, one build, each
  run alone against the four test files that read the interpreter, with a control that passes. The first
  round caught 18 of 35 (one of the 35, a guard in `execute_iterative_resolution` that could never be
  false, was dead code and is removed). The survivors showed where the recordings were thin, and
  inputs were added for each: objects of several properties, a tuple over six items, a lambda in an
  array and in an object, a chained call, a function defined twice, a lambda called with too few
  arguments, a call placed before its dependency in each of five expression kinds, the messages of
  `execute_data_call`, the run-time fallback for qualified names, and an argument read inside a
  namespace. The last complete run caught 31 of 34, and `arg_ns` was caught by a test added after it.
  Two changes survive and are equivalent: `lambda_key_bool` (a boolean can never print as a lambda
  key) and `err_pos` (the position of an argument that fails to convert; no value I could construct
  fails, a date in the year 10000 reads back). The change of a scope's initial size cannot be seen
  by a script and was not injected. The whole suite passes on the final tree: 551 library tests, 488 integration tests in 37 files (8 ignored helpers) and 28 doctests (26 ignored), none failing, on Rust 1.75 (debug build). The library has 118 warnings (it had 119; an unused parameter of `evaluate_arguments_in_caller_context` is gone).
- **Measured.** Callgrind, debug build, one run of the harness (prepare and resolve, the history
  formatted as the tests do), instructions, before against after: lambdas small 12,685,930 to 12,332,930 (-2.8 percent), medium 302,262,745 to 256,173,048
  (-15.3), large 6,397,273,379 to 5,486,963,938 (-14.2), BigBoy 59,141,076 to 56,878,042 (-3.8),
  Unholy 320,274,948 to 290,246,107 (-9.4), `elements_database.mdix` 1,506,696,515 to 1,407,018,875
  (-6.6), a_test 10,114,018 to 10,105,750 (-0.08) and EnumUsage 34,165,799 to 34,167,310 (0.00). The call path
  (`execute_call_raw` before, `execute_data_call` now) on the largest file went from 285.3M to 192.4M
  instructions (32 percent fewer). The harness formats the history of every call, which is 5.6 percent of what it
  measures on the largest file, so the percentages are diluted by the same constant on both sides.
  Release builds, wall-clock time and peak memory were not measured.
- **What is left.** In a call of an imported function on the largest file, `define_variable` (two
  hashes and a `String` per variable) and the object literal that every builder returns are the
  largest costs left; loading the four imported files is 98.9M instructions (7 percent of the
  pipeline) and this drop does not touch it. The language server has not been type-checked by me:
  nothing outside `dixscript/` uses a changed item (searched), and the dependency of `mdix-lsp` on
  a newer `time` cannot be downloaded with Cargo 1.75. `FunctionExecutionError` is public and now
  unused. CI was not run by me on this drop.

### Fixes and Problems: the loader returns the arena Document

- **What it was.** The loader exported the parsed `Document` into an owned tree for the stages that had
  not moved, passed that tree to value resolution and dropped the document after stage 7. The
  resolver then exported the resolved `@DATA` back into the owned tree (`sync_owned_data`, 32.1M
  instructions on the largest corpus file, `elements_database.mdix`), the imported enums it merged
  existed only in the owned tree, stage 8 homogenized an owned tree, and stage 9 copied the resolved
  data into a scratch arena to check the schema. The enhancer's arena copy of the enhanced
  `@QUICKFUNCS` section was exported and then forgotten. The only product was an owned `DixScript`.
- **What changed.** `loader.rs` builds the `Document` through to stage 9 (`compile_document_from_bytes`)
  and has the public entry points `compile_to_document` and `compile_to_document_from_str`;
  `compile_to_resolved_ast`, its string sibling and the internal `compile_source_from_bytes` (removed
  since) are the document pipeline plus one `export`. `general_ast_enhancer.rs` stores the enhanced section back into
  the document. `value_resolver.rs` has `with_document_product`, which merges the imported enums into
  the document's `@ENUMS`, skips the owned data export and returns no owned tree.
  `array_homogenizer.rs` holds the stage 8 walk over the arena (`homogenize_document_data`,
  `homogenize_document`), with `homogenize_data_section` kept as the owned entry point.
  `schema_section_analyzer.rs` has a crate-private `validate_resolved_doc` for stage 9.
  `Runtime/mod.rs` re-exports the new homogenizer functions and got its NOTICE and section. A new
  test file, `tests/loader_document.rs`, and two new tests in `tests/quickfuncs_enhancer_document.rs`
  cover the change.
- **A choice that differs from the plan.** The plan was a switch beside `with_document`. The method
  takes the document itself, `with_document_product(&mut Document)`, so product mode without a
  document cannot be written. The plan also said to call `analyze_doc` for stage 9; it takes a
  `&mut SymbolTable` that it does not use and the loader has none to pass at that point, so the
  loader calls a crate-private method that runs the same checks.
- **Two expectations were wrong, and the code was right.** The stage 8 comment said a hand-written
  `[12.3, 4, 4.9]` gets the same treatment as a computed array. Semantic analysis rejects a literal
  array of mixed numeric types before stage 8, so for text parsed from a source only arrays a
  function computed are promoted; the comment is corrected and `m09_mixed_literal_array` pins the
  rejection. And a `@DATA` section of `= = =` compiles (the data parser recovers), so the test of the
  parse stage uses `@DLM` with `features -> "basic"`, which the corpus also has.
- **Redundant code found while moving it.** The early return for an array of fewer than two elements
  cannot matter, and the rank of the elements is the same before and after recursion, so the first
  port's branch that read the recursed list is gone. Both are in `array_homogenizer.rs` and neither
  changes a result.
- **Behaviour kept on purpose.** The default resolver (`new`, `with_document`) is unchanged, because
  the language server, the benchmarks and the sibling crates call it. `validate_resolved` and the
  owned `homogenize_data_section` keep their signatures. The first log line of each owned entry point
  is still its own name. The imported files are still parsed and enhanced through the
  owned path, and local functions are still registered from the owned enhanced tree.
- **How it was checked.** The unchanged tree (a worktree of origin at 047d5735) and the changed tree
  were run on the 84 corpus files through `compile_to_resolved_ast` and
  `compile_to_resolved_ast_from_str`, two runs of each tree for the first comparison and one of the final
  tree for the second. Everything each returned (the resolved tree with its config entries sorted, or
  the error text) was compared after masking the time of the run (the `created` config entry) and
  sorting the entries of object property lists. 14 of the 84 files fail through the path entry and 23
  through the string entry, whose imports cannot resolve through a label, so the errors are part of
  the comparison. Two runs of the unchanged tree agree on 79 of the 84 files; the changed tree equals
  the unchanged one on those 79 in every pairing, and on the other five at the strongest level two
  unchanged runs agree on (`FullFunctionTest` and `guid_static_test` with digits and GUIDs masked,
  `enum_static_test` and `FullDataTestWithFunc` with scalar values masked, `object_builtins_test` as
  a permutation). There were no differences. The pipeline's log output of the 84 files was compared
  the same way (clock and durations masked): 76 files identical, 1 with the same lines in another
  order and 7 different, which is also what two runs of the unchanged tree give, on the same seven
  files and with differences of the same size; that run was made before the last refactors of the
  homogenizer, which log nothing. The homogenizer was checked against the original owned
  implementation on 4,681 flat arrays and 4,000 random trees (738 and 891 of them changed by the
  original), through the owned entry point and through a document, and every result is equal.
  Bug injection: 37 single changes behind an environment switch in the homogenizer, the enhancer,
  the schema entry, the resolver and the loader, one build, each run alone against the library tests
  of the homogenizer and the two integration files that read the changed code, with a control that
  passes. 36 were caught on the first run. The survivor, `r1`, exports the data into the owned tree
  in product mode; the tree is dropped unread, so no output changes and only the instruction count
  shows it (`sync_owned_data` costs 6 instructions in the measurement below). Before the injection,
  thinking about which branches the tests reach showed that nothing reached `create_failed_result`:
  the loader stops at the sources that fail in the enum phase while semantic analysis is still
  running, so `a_run_that_fails_in_the_enum_phase_returns_no_tree_in_product_mode` was added, with
  the lenient stages, and it catches the injection into that branch. The whole suite
  passes on the final tree: 555 library tests, 498 integration tests in 38 files (9 ignored helpers)
  and 30 doctests (26 ignored), none failing, on Rust 1.75 (debug build); `cargo check --all-targets`
  is clean; the library builds with 118 warnings and `cargo doc` gives 32, both as before.
  The seven Rust sibling crates were type-checked against the changed tree with Rust 1.100 (installed from conda-forge, because the dependencies of the language server need a newer Cargo than 1.75): `mdix-lsp`, `mdix-java` and `mdix-lua`, which depend on `dixscript` by path, and `mdix-cli`, `mdix-ffi`, `mdix-python` and `mdix-wasm`, which depend on the published 1.0.0 and were checked against the local crate through a `patch.crates-io` override. All seven give 0 errors, as they did on the unchanged tree. The build script of `mdix-ffi` regenerates a tracked header (`mdix-go/internal/include/mdix_ffi.h`) whenever it runs; it was restored and is not part of the change.
- **Measured.** Callgrind, debug build, instructions, `elements_database.mdix`, unchanged tree against
  changed tree: `compile_to_resolved_ast` 1,379,063,569 to 1,384,068,710 (+5.0M, +0.36 percent),
  `load_text` 2,045,040,003 to 2,050,106,154 (+0.25), compile, pack and unpack 1,798,519,641 to
  1,803,266,881 (+0.26) and compile and convert 2,180,013,393 to 2,185,142,582 (+0.24). Two runs of
  the unchanged binary differ by 0.014 percent. This drop alone is slightly slower, and the profiles
  show why. `sync_owned_data` goes from 32.1M to 6 instructions. Its data export (24.4M) now happens in
  the final export of the whole document, which is why the two `Document::export` calls cost 47.3M
  against 22.8M for the one before, and the 7.7M it spent dropping the replaced owned data now happens
  when the resolver releases its tree (in `then_some`). Those cancel. What remains is the arena
  homogenizer, 6.87M against 1.86M for the owned one, and that difference of 5.0M is the whole change in
  the total. The cost is the arena accessors, which a debug build does not inline: the walk reaches
  every property of every object in the data. Two changes to read less through the accessors left
  the count where it was and were reverted. Release builds, wall-clock time and peak memory after the
  change were not measured. Peak live memory, measured with a counting allocator on the same file and build: `compile_to_resolved_ast` peaks at 28,133,795 bytes in 779,259 allocations on the unchanged tree and at 27,592,539 bytes in 779,283 on the changed one (1.9 percent lower), and `load_text` at 28,002,723 bytes in 1,073,564 allocations against 27,527,131 bytes in 1,073,581 (1.7 percent lower). The plan listed a higher peak while the document and the owned tree coexist as a risk; the peak is not higher. What the calls retain is unchanged (the owned tree 4,281,155 bytes, the `DixData` 14.06 MB). For scale, the resolved tree of that file is 30,864 allocations and 4,137,134 bytes as an owned copy and 13,332 allocations and 2,728,210 bytes imported into an arena.
- **What is left.** The owned export at stage 4 (22.8M), the enhancer's clone of the owned tree (16.8M
  over the main file and its four imported files) and, on the `load_text` path, the whole-tree clone in
  `determine_dlm_behavior` (18.3M), and the owned tree the resolver still takes for its functions,
  are the bridge this drop leaves in place; they go when stages 5 to 7 stop needing an owned tree and
  when the consumers after stage 9 (binary serialization, DLM, the runtime layer) read the document, so
  that `compile_to_resolved_ast` is no longer on their path. CI was not run by me on this drop.

### Fixes and Problems: the loader builds no owned tree before its last stage

- **What it was.** After the loader began to return the `Document`, it still exported the parse result
  (20.8M instructions on the largest corpus file) to give stages 5 and 6 an owned tree. The enhancer
  cloned that tree (15.5M) and exported its section into the clone, stage 7 took the clone for its
  functions and dropped it when the resolver returned (7.7M, in `then_some`), and every load of a
  file through `load_text` cloned the whole resolved tree before it looked for a `@DLM` section
  (18.2M), whether or not the file had one.
- **What changed.** `loader.rs` no longer exports the parse result: stage 5 is given an empty
  `DixScript` with the document, stage 6 calls `enhance_document`, stage 7 calls
  `ValueResolver::for_document` and its conditions read the document, and `determine_dlm_behavior`
  takes the tree by value in both feature variants. `general_ast_enhancer.rs` has the crate-private
  `enhance_document` and exports the enhanced section only when there is an owned tree to put it in.
  `value_resolver.rs` has the crate-private `for_document` and registers the local functions of a
  product-mode run from the document; `function_interpreter.rs` has `register_document_functions` for
  that. `with_document_product` keeps its signature, but it no longer reads the owned tree passed to
  it. `tests/loader_document.rs` has the new tests.
- **No public API was added.** The new entry points are crate private, because the only caller is the
  loader. The one change a caller can see is that `with_document_product` ignores its owned tree
  (it read the `@QUICKFUNCS` section of it); the method is new in this release and the loader is its
  only caller.
- **Premises read before they were relied on.** The analyzer's constructors only store the owned tree
  and every read of it is in a "no document" arm, so an empty tree is the same as the export, and
  the guard test checks that instead of the reading alone. The resolver's constructors derive two
  hash-table sizes from the owned tree, so `for_document` takes the same two sizes from the document
  rather than leave them at the minimum. The imports resolver already parses each imported file into a
  `Document` and analyzes it in document mode; the statement of the previous entry that imported
  files are parsed with `parse` was wrong, and the loader's section is corrected.
- **Findings of the tests that were not defects of the code.** The first guard test shared one error
  manager between its two analyses, and the second analysis saw the import error of the first again;
  each now has its own. The corpus has four `*_cloud_*` files that go to the network and wait about
  14 seconds each for a timeout, so the guard test leaves them out. A baseline of the corpus has to be
  taken on the day it is compared: the timestamp the compiler adds is masked only within two days of
  the dump, and `ComplexFull.mdix` formats the day of the week, so a dump from a Saturday differs from
  one from a Tuesday by `_WEEKEND` and `_WEEKDAY`.
- **How it was checked.** The unchanged binary was run on the same day on the 84 corpus files through
  `compile_to_resolved_ast` and `compile_to_resolved_ast_from_str`, and the changed tree was compared
  with it the way the previous change was: 79 files equal, the five that differ between two unchanged
  runs equal at the strongest level they agree at, no differences, for both entry points, and again
  for the final tree. The pipeline's log output of the 84 files has the split two unchanged captures
  give: 76 identical, 1 with the same lines in another order, and 7 different, the same seven files.
  Bug injection: 17 single changes in the enhancer, the interpreter, the resolver, the loader and the
  analyzer, one build, each run alone against the library tests and the two integration files that
  read the changed code, with a control that passes. 11 were caught. Six survive. `e4` makes the
  verdict of `enhance_document` always true; the enhancement of a document has no failure to report,
  so nothing can differ. `v1` and `v1b` set the two hash-table sizes of `for_document` to zero; no
  output differs, which is why the sizes are not a correctness matter, and they are still taken from
  the document so that the tables are the size they were. `v4` registers the functions of a document
  that has no data, and `v5` lets product mode fall through to the owned registration, which
  registers the imported functions a second time in the arena; both change cost and not output.
  `l9` removes the local-enums term from the condition that decides whether stage 7 runs: the parser
  already turns a reference to a local enum into an enum value, so stage 7 has nothing to do for
  enum-only data, and the term is the original's, so it stays; the corpus was not run under that
  single change. The three mutations that make the analyzer read the owned tree for its enums, its
  imports or its `@DLM` are caught by the guard. The whole suite passes on the final tree: 555 library tests, 500 integration tests in 38 files (9 ignored helpers) and 30 doctests (26 ignored), none failing, on Rust 1.75 (debug build); `cargo check --all-targets` is clean; the library builds with 118 warnings and `cargo doc` gives 32, both as before. The seven Rust sibling crates were type-checked against the changed tree with Rust 1.100, as before (`mdix-lsp`, `mdix-java` and `mdix-lua` by path; `mdix-cli`, `mdix-ffi`, `mdix-python` and `mdix-wasm` against the local crate through a `patch.crates-io` override): 0 errors for all seven, and the builds left nothing tracked changed.
- **Measured.** Callgrind, debug build, instructions, `elements_database.mdix`, the tree before this
  change against the changed tree: `compile_to_resolved_ast` 1,384,068,710 to 1,332,499,315 (-51.6M,
  -3.73 percent), `load_text` 2,050,106,154 to 1,969,093,730 (-81.0M, -3.95), compile, pack and
  unpack 1,803,266,881 to 1,751,758,423 (-51.5M, -2.86) and compile and convert 2,185,142,582 to
  2,133,261,786 (-51.9M, -2.37). Against the tree before the document became the product, which is
  where this started, that is -46.6M (-3.38 percent), -75.9M (-3.71), -46.8M (-2.60) and -46.8M
  (-2.14), so the loader is now cheaper than it was before the document product, not only as cheap.
  In the first run `Document::export` falls from 47.3M to 26.5M (the export after the parse, 20.8M),
  `DixScript::clone` from 16.8M to 1.3M (the enhancer's copy of the main file), `drop_in_place` of an
  owned tree from 26.8M to 11.4M and `then_some` from 8.0M to 0.3M; in the `load_text` run
  `determine_dlm_behavior` falls from 18.2M to 753 instructions. Release builds, wall-clock time
  and the other corpus files were not measured.
- **What is left.** The export at the end of `compile_to_resolved_ast` (26.5M, of which 24.5M is the
  data) stays until the consumers after stage 9 (binary serialization, the DLM auditors, the runtime
  layer) read the document. The imports resolver still exported an owned tree for each imported file
  and the enhancer cloned it: 1.8M for the exports, 1.3M for the clones and 1.7M for the export of
  the enhanced section, 4.7M in all (0.35 percent of the run), while the analysis of the four files
  is 30.8M and their parsing 41.4M, neither of which is a bridge. The next entry moves that. CI was
  not run by me on this drop.

### Fixes and Problems: imported files stay in the arena

- **What it was.** The imports resolver parsed each imported file into a `Document`, which was the
  right tree for the analyzer and the enhancer, but it then exported an owned tree from it for the
  nested-import walk and for the extraction of functions and enums, attached the config to that
  tree, and the enhancer cloned it and exported the enhanced section into the clone.
- **What changed.** `imports_resolver.rs` only. `ParsedImport` is now `Empty` or `Document(Document)`.
  The recursion takes an `ImportInput`, either `Owned(&DixScript)` (what `resolve_imports` is given,
  unchanged in behaviour) or `Parsed(&mut Document)`. The nested imports and the seed namespaces
  are read from the file's `@IMPORTS` section, the analyzer is given an empty owned tree next to the
  document, and the enhancer is `enhance_document`. `analyze_and_enhance` returns an
  `EnhancedImport` holding the enhanced `@QUICKFUNCS` section, exported from the document, and the
  `@ENUMS` section, cloned from it; the namespace code reads those two. No public signature changed.
- **Premises read before they were relied on.** `parse_document` puts the config section it was
  given into the document, so attaching it again to an exported tree was redundant, and the
  document's config is what the analyzer's version check reads. Imported files are analyzed with the
  same stand-in the main file gets, which the guard test of the previous entry proves is the same as
  the real export for the main file; the recorded import scenarios below show the same for the files
  an import brings in.
- **How it was checked.** `tests/imports_resolver_document.rs` was not changed and passes: its 16
  crafted files (a library with global and scoped functions, defaults, a lambda and an enum, files
  that import it directly, twice over and through each other, a missing, an empty, an unparsable
  and an unanalyzable import, a file that imports itself) have the namespaces and errors that
  the original code gave, and the files the resolver reads give the same namespaces as the same
  files parsed by the caller. The corpus run of the previous entries was repeated against the
  unchanged binary's same-day captures: 79 files equal and the five that differ between two
  unchanged runs equal at their level, for both entry points, no differences, and the pipeline's
  logs have the same 76, 1 and 7 split on the same seven files. Bug injection: 8 single changes (the
  nested imports read as empty, the seed namespaces empty, the functions or the enums of the
  namespace dropped from the document path, the same two dropped from the owned path, and the
  analyzer reading the owned tree for its enums or its imports again), one build, each run alone
  against the imports tests, the loader tests and the enum registry tests, with a control that
  passes. All 8 were caught; the two analyzer changes are caught through the files an import brings
  in as well. A ninth change, a second arm for the empty file, could not change anything and was
  not run.
- **Measured.** Callgrind, debug build, instructions, `elements_database.mdix`, the tree of the
  previous entry against this one: `compile_to_resolved_ast` 1,332,499,315 to 1,327,400,148 (-5.1M,
  -0.38 percent), `load_text` 1,969,093,730 to 1,964,519,408 (-4.6M, -0.23), compile, pack and unpack
  1,751,758,423 to 1,747,178,820 (-4.6M, -0.26) and compile and convert 2,133,261,786 to
  2,128,736,010 (-4.5M, -0.21). Against the tree before the document became the product that is
  -51.7M (-3.75 percent), -80.5M (-3.94), -51.3M (-2.85) and -51.3M (-2.35). In the first run,
  `Document::export` falls by 1.8M (the exports of the four imported files), `DixScript::clone` by
  1.3M (the clones, which are gone), the drops of owned trees by 1.3M, and the enhancer's own
  section export (1.7M) moves into `analyze_and_enhance` because the namespace needs owned
  functions. The analysis of the imported files (30.8M) and their parsing (41.4M) are not bridge and
  are untouched. Release builds and wall-clock time were not measured.
- **What is left.** Nothing of the imports path is owned except what a namespace holds, which is
  the `Vec` of owned functions and the enums section. Holding the imported files' functions in an
  arena instead would change `ImportedNamespace`, which the language server and the type inference
  read, so it is a change of public shape and was not made. The interpreter still copies the
  functions of every imported namespace into the document's arena once (1.3M).

### Fixes and Problems: binary serialisation reads the Document

- **What it was.** `BinaryPacker::pack` read an owned `DixScript` and `BinaryUnpacker::unpack` built
  one, so `compile_with_dlm_from_str` exported the compiled document, cloned the exported tree to
  put the default security section on the clone, and packed the clone.
- **What changed.** `BinaryPacker::pack_document(&Document)`, `BinaryUnpacker::unpack_document(&[u8])`
  and `BinaryDocumentResult` are new. Under them are `ValueEncoder::encode_node`,
  `ValueDecoder::decode_node`, `write_document_section` on the data and security writers and
  `read_document_section` on the data and security readers. `pack` and `unpack` keep the owned
  code and their signatures. The shared parts (the section frames, the reads that turn bytes into
  text, the tail of the blob and regex encoders, the entry type read) were pulled into helpers that
  both entry points call. `compile_with_dlm_from_str` compiles to the document, sets the security
  section on the document and packs it; it exports only for a source with a compressor or an
  encryptor. No existing public signature changed; the new public names were agreed before they
  were written.
- **Premises read before they were relied on.** The owned writers and decoders are public, so the
  original code stays in the crate as the oracle, which is why the owned entry points were not made
  wrappers: that would have removed the oracle and, measured, made the owned path 1.6 percent
  slower. The pack and unpack `Debug` of a node equals the owned value's, so error messages that
  print a value are reproduced without a conversion of the whole tree. One earlier figure is
  corrected here: the ceiling of this slice had been put at 28M of the pack and unpack cost, but the
  `pack` and `unpack` totals (118.6M and 117.8M) are almost all SHA-256 (117.8M each), and the
  encode (67.9M) and decode (104.2M) run on rayon worker threads, so they were never under those
  totals.
- **How it was checked.** Same-day baselines from the unchanged binary: the corpus through pack and
  unpack twice, and callgrind of the entry points. Raw bytes cannot be compared, because every
  packed file of two runs of the unchanged binary differs (the `@CONFIG` timestamp and the checksum),
  so the sections were compared instead: of 68 packed files, 177 sections, 88 are byte for byte what
  the unchanged binary wrote and 89 differ between two runs of the unchanged binary as well (the
  timestamp, and the clock and random builtins in the data); no section differs where the unchanged
  binary is stable. `tests/binary_document.rs` (18 tests) compares the new paths with the owned
  code that is still in the crate over the corpus, hand-built trees, 24 failing values, every
  single-byte edit and truncation of 17 encoded values, every truncation of a full file, malformed
  sections and the loader flow. Bug injection: 41 single changes (the encoder's boolean, array
  element type, object key, tuple range, enum fallback, statistics, tuple tag, error position and
  blob message; the data writer's group items, table path join, object check, property count and
  simple name; the security writer's block key and field count; the packer's security section, the
  document arms of `Source` for config, enums, entry count and security; the decoder's integer,
  boolean, blob prefix, tuple range, array depth, array limit, object key, statistics and enum
  bytes; the readers' group items, table path filter, object check, simple name and field key; the
  assembly's shift of the second arena, config, enums and security arena; the loader's security
  section), one build, each run alone against the new tests with a control that passes. 40 were
  caught. The survivor changes the factor 150 of the size estimate, which both entry points share,
  so no comparison between them can see it.
- **Measured.** Callgrind, debug build, instructions, `elements_database.mdix`, against the unchanged
  tree. `compile_with_dlm_from_str` 1,542,687,433 to 1,483,678,615 (-59.0M, -3.83 percent), the same
  482,822 byte result: the export (24.7M), the clone (18.2M) and the drops of both owned trees
  (20.5M, to 2,156 instructions) are gone, the document drop rises 0.4M and the encode costs 3.7M
  more (71.6M against 67.9M, because the arena accessors are not inlined in a debug build). Compile,
  pack and unpack with no owned tree anywhere (`compile_to_document`, `pack_document`,
  `unpack_document`) is 1,707,822,190 against 1,746,897,446 for the owned flow (-39.1M, -2.24
  percent). The unpack decode alone is 104,179,579 to 102,021,353 (-2.2M, -2.1 percent): the arena
  decoder is not measurably cheaper than the owned one in a debug build, and the gain of
  `unpack_document` is the export it saves a document reader (24.7M) and the cheaper drop, not the
  decoding. The owned flow (`compile_to_resolved_ast`, `pack`, `unpack`) is unchanged: 1,746,897,446
  to 1,747,333,753 (+0.4M, +0.02 percent, no code on that path changed). Release builds and
  wall-clock time were not measured.
- **A problem found and not changed.** Editing a length field of a packed file so that the bytes
  after it are read as a count can make the section readers allocate for that count before they read
  anything. Setting the name length of the first `@ENUMS` entry of a 651 byte file to zero makes the
  characters of the name `Colo` the field count (1,869,377,347; this entry first gave
  1,869,376,323, which does not produce the message), and both unpackers end with `memory
  allocation of 89730112656 bytes failed` and abort the process. It is in the `@ENUMS` reader, which
  this slice did not touch, and the data and security readers size a `Vec` from a count the same
  way. A file only reaches that code with a valid checksum, so it needs a crafted file, but the
  result is an abort and not an error. Because both entry points do it, the byte-edit tests run only
  on the value decoder, whose counts and string lengths are checked against a limit before anything
  is allocated (its object key lengths are not, see the entry on counts in a binary file below), and
  truncations, which change no count, run on whole files. The counts were fixed afterwards, see the
  entry on counts in a binary file below.
- **What is left.** `unpack_document` has no production caller yet: `load_text` after a binary
  unpack reads an owned tree through `DixData::from_ast`, and the auditors diff two owned trees, so
  the document unpacker pays when those read a document. `determine_dlm_behavior` packs an owned
  tree on its compressor and encryptor branch, and `DLMPipelineExecutor::execute` reads an owned
  tree, so a source with modules still exports once (both changed in the next drop, see the entry
  on the DLM pipeline below). The hostile-count allocations above are a robustness fix across three
  readers and were not part of this slice (they were fixed later, see the entry on counts in a
  binary file below).

### Fixes and Problems: the DLM pipeline and the Enhanced auditor read the Document

- **What it was.** `DLMPipelineExecutor::execute` and the auditors read an owned `DixScript`, so
  `compile_with_dlm_from_str` exported the compiled document before it ran a source with a
  compressor or an encryptor, and `load_text` cloned the exported tree to put the default security
  section on the clone and pack it. The Enhanced auditor cloned the tree again to hold it.
- **What changed.** `DLMPipelineExecutor::execute_document(&mut Document, Vec<u8>)`,
  `IAuditor::start_audit_document` (a default method that exports the document, so existing
  implementors keep working) and `EnhancedAuditor::new_document` are new public items. The
  executor runs both entry points over a private `Tree`, the Enhanced auditor holds an
  `AuditedTree` (owned or document), and both built-in auditors share one private `start`. The
  loader's two paths use them: `compile_with_dlm_from_str` calls `execute_document`, and
  `determine_dlm_behavior` takes the document as a parameter. `execute`, `EnhancedAuditor::new`
  and `start_audit` keep their signatures and their code. The names were agreed before they were
  written. This was not the recommendation: the measured share of tree work in a DLM run was small
  (the next but one entry down), and it was done on request.
- **How it was checked.** `tests/dlm_document.rs` (6 tests) compares the document paths with the
  owned ones, as described in its section. The unchanged tree was built from a worktree and run
  through six of the seven auditor edits (not the removed `@SECURITY` block); its summaries equal
  the ones the tests assert. The crate compiles
  with no features, `dlm`, `dlm-auditor`, `dlm-encryptor` and `dlm-compressor` with `dlm-auditor`.
  Bug injection: 22 single changes (the executor's document arms for the `@DLM` section, the copy
  for the auditor, reading and storing the security section, the owned store, the binary it is
  handed; the auditor's document arms for config, DLM, enums, data count, security count, pack,
  reading the previous snapshot and the document constructor; the owned data count; the
  comparison; the trait's default method; the loader's binary on both paths, the audit-only
  document and the security step of `determine_dlm_behavior`), one build, each run alone with a
  control that passes. 20 were caught. Two survive: the executor calling `start_audit` with an
  empty tree instead of `start_audit_document` (both built-in auditors ignore the tree, so it is
  not observable), and skipping the default security section in `determine_dlm_behavior`, which
  does nothing on every corpus file because the compile already attaches that section to a source
  with an encryptor. Three first attempts at the count mutants added one to both the current and the
  previous count, which cancels, and a fourth was written with the wrong default; all four were
  rewritten before being counted.
- **Measured.** Callgrind, debug build, instructions, `elements_database.mdix` with `DCompressor.gzip`
  and `DEncryptor.aes256` (and with `DAuditor.enhanced` where stated), against the unchanged tree,
  with the audit, key and encrypted files deleted before every run.

  | Scenario | Before | After | Change |
  |---|---|---|---|
  | `compile_with_dlm_from_str`, gzip and aes256 | 2,724,230,459 | 2,699,619,820 | -24.6M (-0.90 percent) |
  | the same with the Enhanced auditor, first run | 3,217,206,272 | 3,180,266,504 | -36.9M (-1.15 percent) |
  | the same, second run (a previous snapshot exists) | 3,521,326,683 | 3,471,639,333 | -49.7M (-1.41 percent) |
  | `load_text`, gzip and aes256 | 3,396,075,731 | 3,374,234,650 | -21.8M (-0.64 percent) |
  | `load_text` with the Enhanced auditor | 3,876,476,601 | 3,834,996,313 | -41.5M (-1.07 percent) |

  In the auditor run of the in-memory path the export (24.9M) and the owned clone (18.5M) are
  replaced by a document clone (8.6M), the drops of the owned trees (20.4M) are gone and the
  document drops rise by 4.1M, and the arena encode of the snapshot costs about 5M more than the
  owned one in a debug build. Those pieces add up to about 46M against the 36.9M measured, so about
  9M of cost was not traced. Release builds and wall-clock time were not measured.
- **A mistake in the measurement, corrected.** The auditor writes its audit file next to the source
  file, not into the output directory, so a first set of baselines that deleted only the output
  directory read an audit file that grew by a 650 KB snapshot with every run, and the first
  `after` run came out 1.1G instructions (27 percent) worse than `before` for that reason alone. The
  numbers above were taken with every generated file deleted before each run. The costs of
  `AuditFileManager::count_entries` quoted before this were taken from the grown file and were too
  high: on a clean run it is 89.9M (2.8 percent) with one entry in the file and 359.5M (10.2 percent)
  with two, which is more than linear in the size of the file on those two points. It scans the
  whole audit file with a regex on every append, and the file holds a base64 snapshot of the whole
  binary per entry. Not changed.
- **A problem found and not changed.** The Enhanced auditor never reads a snapshot back. It writes
  `ast_snapshot="..."` inside the quoted `changes_summary` and looks for `ast_snapshot -> "..."`, so
  every compilation records `Initial compilation` and the comparisons of the previous and the
  current tree (and with them `unpack_document`'s only caller) are not reached from a real audit
  file. The tests supply the snapshot in the form the pattern reads. Fixing the pattern would turn
  the comparisons on for everyone, and an unchanged tree already reads as `2 added` because the
  snapshot has no `@DLM` section, so it is a behaviour decision and was left to the owner.
- **What is left.** `DixData::from_ast` still reads the exported tree, so `load_text` still exported
  once (it stopped in the next drop, see the entry on `DixData` at the end), and the DLM reverse path
  never held a tree. The compressor, the encryptors and the audit
  file I/O (gzip is about 1,140M instructions, about 42 percent of the in-memory gzip and aes256
  run in a debug build, mostly an artefact of the unoptimised build) do not read a tree and were not
  touched.

### Fixes and Problems: DixData reads the Document

- **What it was.** `load_text` and `load_from_str` compiled to a `Document`, exported it to an owned
  `DixScript`, and handed the tree to `DixData::from_ast`, which read it once and dropped it.
- **What changed.** `DixData::from_document(&Document, ..)` is new, with `node_to_dix_value` under it.
  `load_text` and `load_from_str` call it, so neither exports. `determine_dlm_behavior` takes the
  document instead of an exported tree; the one path that has to change a security section works
  on a clone of the document, so the `DixData` that is returned has the section the compile gave it.
  `from_ast` keeps its code and its signature, and the parts that do not depend on the form of the
  tree (the assembly, and what happens to an entry once its values are converted) were pulled into
  helpers that both constructors call. The name was agreed before it was written. Removed, because
  nothing calls them any more: the private `DixLoader::compile_source` and
  `compile_source_from_bytes`. Comments in `benches/config_throughput.rs`,
  `benches/general_parser_benchmark.rs`, `src/Builtins/Static/enum_object.rs`,
  `tests/enum_resolution_regression.rs`, `mdix-wasm/tests/dlm_compression.rs`,
  `others/arena_scope_probes/README.md` and `arena-ast.md` still use `compile_source` as the name of
  the pipeline; they were not changed.
- **Measured, and a conversion that was reverted.** Callgrind, debug build, instructions. `load_text`
  on `elements_database.mdix`: 1,964,587,111 to 1,936,773,110 (-27.8M, -1.42 percent). The export
  (24.7M) and the drop of the owned tree (9.8M) are gone; reading the arena in `flatten` costs 6.8M
  more than reading the owned tree (261.5M against 254.7M), because the arena accessors are not
  inlined in a debug build. `load_from_str` on a 68 KB source: 339,140,792 to 333,717,953 (-1.60
  percent), on a small one 9,156,412 to 9,046,345 (-1.2 percent). The two decompile paths
  (`decompile_with_dlm_from_bytes` and the file one) were first switched to `unpack_document` and
  `from_document` as well. On compile then decompile of `elements_database.mdix` with gzip and
  aes256 they came out at 3,686,419,559, 3,676,044,990 and 3,673,106,304 against 3,673,168,183,
  3,677,962,448 and 3,675,170,901 before, which is noise (the gzip of data that holds a fresh
  timestamp varies by up to 13M from run to run), and the pieces added up to about -1.2M. Under the
  rule that a conversion stays only where the count drops, both sites were put back to `unpack` and
  `from_ast`. `compile_to_resolved_ast` is unchanged: 1,327,474,058 to 1,327,581,144 (+0.01 percent).
  Release builds and wall-clock time were not measured.
- **How it was checked.** `tests/dix_data_document.rs` (8 tests) compares the two constructors as
  described in its section, over the corpus, hand-built trees and the loader paths, and the existing
  suite runs `load_text` and `load_from_str` throughout. Bug injection: 24 single changes (the
  conversion's booleans, scientific notation, interpolated strings, array items, enum default and
  lookup, tuples, blobs, regexes and object keys; the security fields and block keys; table
  property names, group items, object properties and their keys, and the aggregates; the enums, DLM
  and config the document constructor reads; the loader's missing-data check, the flags of
  `load_from_str` and the security section of the document that `load_text` returns), one build,
  each run alone with a control that passes. One survived the first round, the missing-data check of
  `load_text`, because nothing exercised `throw_on_missing_sections`; a test was added and all 24
  were then caught. No mutant was injected into the shared flatten helpers, which both constructors
  use alike, so a comparison between them cannot see a change there; the existing library tests of
  `DixData` cover them.
- **What is left.** `from_ast` and `from_document` are about 600M instructions of the 1,937M of
  `load_text` on this file, and almost none of that is reading the tree: the prefix index is 335M
  (mostly `index_key` splitting strings and inserting into hash maps), the flattening 261M (mostly
  building `DixValue`s and inserting them), the aggregates 71M. The decompile paths and
  `DataBuilder` still go through an owned tree.

### Fixes and Problems: counts in a binary file no longer size allocations

- **What it was.** The readers of `@CONFIG`, `@ENUMS`, `@DATA` and `@SECURITY` and the offset table
  of `BinaryUnpacker` reserved `Vec` capacity from a count they had just read as an `i32`: 11 places
  in the readers (config entries; enums and the fields of an enum; data entries, table properties
  and group array items, in the owned and the document reader where both exist; security entries
  and the fields of a block, in both) and the section count of the header. A file with a valid
  checksum could claim 2,147,483,647 of anything, and `unpack` and `unpack_document` ended with an
  allocation failure that aborts the process (25,769,803,764 bytes for the section count,
  103,079,215,056 for the fields of an enum, 154,618,822,584 for the first case of the entry-count
  test, and 89,730,112,656 for a file whose first enum name length was set to zero, so that the
  letters `Colo` became the count). A negative count panicked with a capacity overflow.
- **What changed.** `BinarySerializationContext::checked_capacity(count, what)` (crate private)
  returns an error for a negative count (`Invalid enum field count: -1 at Root`) and otherwise
  `min(count, 1,024)`, and each of the 12 places reserves that. Loops still run `count` times, so a
  count the data cannot back fails at the first missing element with the read error it gave before,
  and files that read before read the same. The error goes through the reader's `read_err`, or, for
  the section count, through `corrupted_header` and the context's error list. No public item changed.
  `binary_serialization_context.rs`, `config_section_reader.rs` and `enums_section_reader.rs` had no
  NOTICE and no section in this document; both were added.
- **Measured.** Callgrind, debug build, instructions, `elements_database.mdix` compiled, packed and
  unpacked with `unpack` and `unpack_document`: 1,941,158,159 and 1,940,283,761 before, 1,941,647,934
  and 1,942,140,295 after (the means differ by +1.2M, +0.06 percent; the same binary varies by
  0.5M to 0.9M between runs). `DataSectionReader::read_entries` over both paths goes from 206.2M to
  207.6M (+0.67 percent) and `checked_capacity` itself is 0.31M in all. A vector that held more than
  1,024 elements now grows by pushes; 3,000 data entries and 2,500 enum fields read in full on both
  paths. Release builds and wall-clock time were not measured.
- **How it was checked.** `tests/binary_hostile_counts.rs` (8 tests). On the unchanged tree four of
  the five hostile tests abort the test binary and the fifth (a negative count) fails; the three
  controls pass. After the change all 8 pass. Bug injection: 31 single changes (for each of the 12
  places, the reservation cap bypassed and the error turned into zero; in the helper, the negative
  check removed, zero rejected, the count left out of the message, no cap and the larger of count
  and cap), one build, each run alone with a control that passes. 29 were caught. Two survived, both
  equivalent: reserving 0 or 1 element up front changes only when the vector grows.
- **What is left (found, not changed).** (1) The length prefixes of names and object keys had the
  same problem; they are fixed in the entry on lengths below. (2) `BinaryHeader::validate` had no caller, so `unpack` checked neither the magic number,
  nor the version, nor a section count above 10, nor the table position; it is called now, see the
  entry on the header below. (3) `SectionReaders/imports_section_reader.rs` was not declared in
  `SectionReaders/mod.rs` and was not compiled; it and the writer next to it are deleted, see the
  entry on the two files below.

### Fixes and Problems: the converters read the Document

- **What it was.** `DixConverter::to_hashmap`, `to_json`, `to_json_flat`, `to_toml` and `to_mdix`
  read an owned `DixScript`, so a caller that had compiled to a `Document` exported it first, and
  `to_mdix` cloned the data section as well.
- **What changed.** Five public methods are new: `to_hashmap_document`, `to_mdix_document`,
  `to_json_document`, `to_json_flat_document` and `to_toml_document`. Each reads the arena `@DATA`
  in place and returns what the owned method returns for `document.export()`. The code that reads
  `@CONFIG` and `@ENUMS` (owned types in a `Document`) is shared: `enum_table`, `write_mdix_head`
  and `finish_mdix` were pulled out of the owned methods, which keep their signatures and behaviour.
  `to_mdix_document` with `inline_enum_values` exports once, because that option rewrites an owned
  tree. No code in the workspace calls the new methods yet: `mdix-cli` and the bindings depend on the
  published 1.0.0, and the benches use the owned ones.
- **Measured.** Callgrind, debug build, instructions, `elements_database.mdix` compiled and converted,
  the same output bytes from both paths:

  | Output | Owned | Document | Change |
  |---|---|---|---|
  | `to_json` (372,769 bytes) | 1,505,990,895 | 1,477,829,936 | -28.2M (-1.87 percent) |
  | `to_json_flat` (868,551) | 1,716,615,995 | 1,688,715,137 | -27.9M (-1.63 percent) |
  | `to_toml` (465,258) | 1,846,352,544 | 1,817,957,471 | -28.4M (-1.54 percent) |
  | `to_mdix` (427,433) | 1,430,195,087 | 1,371,587,148 | -58.6M (-4.10 percent) |

  The export (24.7M) and the drop of the owned tree (10.1M) account for 34.8M; the three JSON and
  TOML outputs get 80 to 82 percent of that. `to_mdix` gets 23.8M more, by subtraction and not
  traced, which is the clone and drop of the data section that the owned `to_mdix` makes. The
  owned runs did not move (`to_json` 1,506,107,792 to 1,505,990,895, `to_toml` 1,846,573,405 to
  1,846,352,544, `to_mdix` 1,430,193,262 to 1,430,195,087), so splitting out the shared helpers
  cost nothing measurable. Release builds and wall-clock time were not measured.
- **How it was checked.** `tests/converter_document.rs` (6 tests) as described in its section, and a
  doctest on `to_json_document` and one on `to_mdix_document` that compare them with the owned method.
  Bug injection: 37 single changes in the document code (the separators, colons, blank line and
  grouped index of `to_mdix_document`, the config argument, every value format of
  `format_node_for_mdix` that could be changed alone, the enum rename lookup, the enum tables of
  the flat and JSON paths, the aggregate and merge rules of the flattening, the pretty flag, the
  fallback for a value that does not convert, the nested inserts of JSON and TOML, and the
  categorizing of object properties), one build, each run alone with a control that passes. All 37
  were caught. No change was injected into the shared helpers (`enum_table`, `write_mdix_head`,
  `finish_mdix`, `dix_value_to_json_value`), which both paths use alike, so a comparison between
  them cannot see one; the converter's library tests cover them.
- **What is left.** `merge.rs` and `DataBuilder` were measured and not changed. In a `merge_files`
  run the export is 25.2M of 3,161,594,890 and 50.1M of 5,754,429,979 (two sources); the merge
  itself is 76.3M and 184.4M. The larger costs are not the tree: `merge_files_weighted` builds
  its loader with `DixLoader::new()`, so `log_info` is 1,001,336,805 (31.7 percent) and 1,998,178,532
  (34.7 percent) of those runs against about 20.6M in a silent compile, and `DixData::from_ast`
  is 601.9M and 663.8M. The loader was silenced afterwards, see the entry on the merge loader below. `DataBuilder`
  builds an owned tree from nothing, so there is no compiled tree to avoid exporting.

### Fixes and Problems: lengths in a binary file no longer size allocations

- **What it was.** Six places read a length as an `i32`, cast it with `as usize` and allocated
  `vec![0u8; length]` before reading the bytes: the key of a config entry, the names and paths read
  by the enums, data and security readers (one `read_string` each, used for every name and path of
  the section), and the key of an object value in the owned and in the node decoder. A negative
  length (`-1`, `i32::MIN`) panicked with a capacity overflow: all 34 negative cases over the 17
  places in `tests/binary_hostile_lengths.rs` did, before the change. `i32::MAX` and 2,000,000,000 were
  rejected only because the end of the data came first: the sandbox hands out a zeroed allocation of
  that size lazily, and the allocator still saw one request of 2,147,483,647 bytes, which a machine
  that refuses it turns into an abort.
- **What changed.** `BinarySerializationContext::checked_length(length, what)` (crate private)
  returns an error for a negative length (`Invalid name length: -1 at Root`, `config key`, `object
  key`), and `read_exact_vec(reader, length)` reads the bytes: at most 4,096 bytes are allocated
  up front, and a longer string is read into a buffer that grows with the bytes that arrive. Too few
  bytes is the `UnexpectedEof` error with the text `failed to fill whole buffer` that `read_exact`
  gave, so the errors of truncated files did not change. No upper limit was added to names or
  keys, so a file that read before reads the same.
- **Measured.** Callgrind, debug build, instructions, `elements_database.mdix` compiled, packed and
  unpacked with `unpack` and `unpack_document` (means of two runs): 1,940,720,960 before the counts
  change, 1,941,894,115 after it (+0.06 percent), 1,946,925,946 after this one (+0.26 percent on top,
  +0.32 percent in all). `DataSectionReader::read_entries` over both paths goes from 207.6M to
  212.8M, and `read_exact_vec` is 24.7M inclusive of the reads it makes. The added cost is the two
  calls around each string, which a debug build does not inline; a release build was not measured.
- **How it was checked.** `tests/binary_hostile_lengths.rs` (6 tests) and five unit tests of
  `checked_length`, `checked_capacity` and `read_exact_vec` in `binary_serialization_context.rs`. On
  the sources of the previous entry, the allocator test fails with `a request for 2147483647 bytes
  was made while reading hostile lengths` and the negative-length tests panic; after the change all
  pass. Bug injection: 21 single changes (for each of the six places, the error turned into an
  empty name and the zeroed allocation restored; in the helpers, the negative check removed, zero
  rejected, the length left out of the message, the up-front path always taken, the check for
  too few bytes removed, the boundary moved by one, the starting capacity set to zero, and the
  `take` limit set to everything and to one more than the length), one build, each run alone with a
  control that passes. 19 were caught. Two survived and are equivalent: the boundary between the two
  read paths and the starting capacity of the growing buffer change how memory is obtained and not
  what is read. The check for too few bytes survived the integration tests at first, because every
  reader reads again after a name and meets the end of the data there, and was caught by the unit
  test that calls `read_exact_vec` on its own.
- **What is left.** Nothing found. `BinaryHeader::validate` and the two files that were not
  compiled are dealt with in the entries below.

### Fixes and Problems: the header and the offset table are validated

- **What it was.** `BinaryHeader::validate` checks the magic number, the format version, a section
  count between 0 and 10 and an offset table position past the header, and nothing called it:
  `BinaryUnpacker` read the header and went on, so a file with any of them wrong was read as if it
  were fine. The offset table had a second hole, found with a throwaway probe that patched the id,
  the offset and the length of the first entry to five values each (`i32::MAX`, `-1`, `i32::MIN`,
  1,000,000 and 0): every value was rejected with an error except `offset = -1` and `length = -1`,
  which panicked in both `unpack` and `unpack_document` where the section is cut out of the data.
- **What changed.** `decode_file`, which both unpack paths share, calls `header.validate()` right
  after it reads the header and returns its text as a corrupted header error (`Invalid magic
  number: 0x4D444959`, `Invalid version: 2.0.0`, `Invalid section count: 11`, `Invalid offset
  table position: 15`). `read_offset_table` rejects an entry whose offset or length is negative, or
  whose end (the sum, taken as an `i64`) is past the end of the data: `Offset entry 0 lies outside
  the data: offset -1, length 40`. The check of the count in `read_offset_table` from the entry on
  counts stays as a second layer that no file reaches any more. A file with another version than
  1.0.0 is refused now, which is the version the packer writes, so every file it wrote still
  unpacks; a later format version will need `is_valid_version` to accept it.
- **Measured.** Callgrind, debug build, instructions, `elements_database.mdix` compiled, packed and
  unpacked with both paths (means of two runs): 1,946,925,946 before, 1,946,996,887 after (+0.004
  percent, which is inside the run-to-run noise of the same binary).
- **How it was checked.** `tests/binary_header_validation.rs` (9 tests). On the unpacker from before
  the change, the four tests that require a rejection of the header fields failed and the controls
  and boundary tests passed; the two offset table tests were written after that run, and the probe
  above shows the panic they pin. Bug injection: 13 single changes (the call skipped; in
  `validate`, the magic check, the version check, the lower and the upper limit of the section
  count, zero and ten refused, the position check and position 16 refused; in the offset table,
  the negative offset, the negative length, the end past the data and an end exactly at the end of
  the data refused), one build, each run alone with a control that passes. 12 were caught. One
  survived and is equivalent: removing the check for a negative section count from `validate`
  changes nothing a caller can see, because `checked_capacity` in `read_offset_table` refuses it
  with the same text (`Invalid section count: -1`).

### Fixes and Problems: merge_files compiles with a silent loader

- **What it was.** `MdixMerger::merge_files_weighted`, which `merge_files` calls, built its loader
  with `DixLoader::new()`, which writes every log line of every compile to stderr. In the profile
  of a merge that was `log_info` 1,001,336,805 instructions of 3,161,594,890 (31.7 percent) for a
  large file and a small one, and 1,998,178,532 of 5,754,429,979 (34.7 percent) for a large file
  and a copy of it (see the entry on the converters above).
- **What changed.** The loader is `DixLoader::new_silent()`. Its documentation states that the
  results it returns are identical to the logging loader's, and the failure text of a compile
  travels in the `Err` (`Semantic analysis failed: ["Enum 'Color' not found in property 'x'"]`), so
  what a caller gets back is the same. What is gone is the live output on stderr, including the
  warnings the loader only logs (for example `AST enhancement had N issue(s)`). `merge.rs` had no
  NOTICE and no section in this document; both were added.
- **Measured.** Callgrind, debug build, instructions, `merge_files` over two sources:

  | Merge | Before | After | Change |
  |---|---|---|---|
  | large file and small file (16,644 entries) | 3,161,594,890 | 2,047,077,511 | -35.3 percent |
  | large file and a copy (18,821 entries) | 5,754,429,979 | 3,539,542,534 | -38.5 percent |

  The entries are the same before and after. The saving is a little more than `log_info` alone
  (1,114.5M against 1,001.3M and 2,214.9M against 1,998.2M); the rest is other logging on the
  same path and was not traced. Release builds and wall-clock time were not measured.
- **How it was checked.** `tests/merge_files_quiet.rs` (5 tests). On the logging loader four pass,
  as they should, because they pin what must not change: the merged data against `merge_all` over
  the same sources compiled with the logging loader, and the error text for a source that does not
  compile and for a file that is not there against the text the loader gives. The fifth fails with
  the loader's `[Info]` lines, which is the change: it runs the merge in a child process and
  requires an empty stderr, next to a control run that requires the logging loader to write
  `[Info]`. The change is one line, so the reverse of it, the original line, was the injected bug.
- **What is left.** `DixData::from_ast` is 601.9M and 663.8M of those merges; the merge itself is
  76.3M and 184.4M. `hot_reload.rs` still builds its loader with `DixLoader::new()`.

### Fixes and Problems: two files that were not part of the crate are gone

- **What it was.** `SectionReaders/imports_section_reader.rs` and
  `SectionWriters/imports_section_writer.rs` were not declared in the `mod.rs` of their folders, so
  neither was compiled. Nothing referred to either name in the Rust sources, the documents, the
  manifests or the workflows, and the binary format has no imports section: `SectionWriters/mod.rs`
  says `IMPORTS`, `QUICKFUNCS` and `DLM` are compile-time only. The reader carried the same
  unchecked count and the same three unchecked lengths that were fixed in the live readers.
- **What changed.** Both files are deleted. An archive cannot delete a file, so the change is a
  `.mdix/patches/patch.mdix` with two `delete_file` entries, to be run with `dry_run` first. No
  compiled code changed: the library still has 118 warnings and rustdoc 32.
- **How it was checked.** A search of every Rust, markdown, TOML, mdix, yaml and json file for both
  file names and both type names found only the two files themselves. `patch.mdix` was compiled
  with the compiler of this repository and converted to JSON, which lists exactly the two paths.

### Fixes and Problems: log messages are built only when they will be written

- **What it was.** The release profile of `compile_to_document` (callgrind, symbols kept, the same
  optimization flags as the shipped build) showed `alloc::fmt::format::format_inner` at 126.4M of
  436.2M instructions (29.0 percent), and `malloc` plus `free` at about 31 percent. Most of the
  `format!` calls were the argument of a logging call: `self.error_manager.log_info(&format!(..))`
  builds the `String`, then `log_info` locks the manager, finds that output is off (a silent
  loader) or that the level is below the filter (every Debug line under the default Info filter),
  and drops it. `ValueResolver::resolve` alone made 24,162 such calls in this compile.
- **What changed.** `ErrorManager` has `would_log(level)` and the lazy forms `log_debug_with`,
  `log_info_with`, `log_warning_with` and `log_error_with`. A lazy form asks `would_log` first and
  runs its closure only when the line would be written. The closure runs with the lock released.
  456 call sites in 60 files were rewritten mechanically from `x.log_l(&format!(..))` to
  `x.log_l_with(|| format!(..))`; a script matched the parentheses with string and comment
  awareness and left nothing unmatched. Three wrapper types needed the same forms to be callable:
  `BinarySerializationContext`, `DLMModuleBase`, `ConfigSectionHandler`, `CycleDetectionValidator`
  and `KeyResolver` (the last three private). Two private helpers had no caller left and are
  removed: `ConfigSectionHandler::log_warning` and `KeyResolver::log_debug`. `GeneralParser::advance`
  and `split_config_tokens` clone no more: the profile showed `TokenType::clone` at 12.9M inclusive
  (66,961 clones in `advance`, 68,121 in the splitter), so tokens are moved, and a consumed slot
  of the parser's vector keeps an `EndOfFile` placeholder.
- **Measured.** Callgrind, instructions, `compile_to_document` of `elements_database.mdix` with its
  four imports:

  | Step | Release | Debug |
  |---|---|---|
  | before | 436,201,913 | 1,288,321,069 |
  | lazy logging | 316.7M (-27.4 percent) | 1,113,261,502 |
  | and tokens moved | 294,104,604 (-32.6 percent total) | 1,071,494,981 (-16.8 percent total) |

  `format_inner` inclusive went from 126.4M to 24.9M in release. Release wall-clock, minimum of 60
  runs, three alternating runs of the old and the new binary on a noisy machine (the TOML parse
  used as a control moved by about 6 percent): 53.1, 53.8, 53.7 ms before and 42.1, 45.3, 46.1 ms
  after, about -17 percent. Instruction counts are exact; the wall-clock figure is not.
- **How it was checked.** The 84 `.mdix` files of `mdix_files` were compiled by the unchanged and
  the changed binary with the logging loader (which writes every line, and
  `elements_database.mdix` asks for `debug_mode -> "verbose"`, so the Debug lines are written too).
  The stderr of each was normalized (colors, timestamps, durations) and sorted: 76 files are
  identical line for line, and the other 8 (`FullFunctionTest`, `datetime_static_test`,
  `enum_static_test`, `guid_static_test`, `object_builtins_test`, `CompleteFeature`, `ComplexFull`,
  `FullDataTestWithFunc`) have the same number of lines and differ only in values that also differ
  between two runs of the unchanged binary (dates, GUIDs, hash-ordered lists). The result line of
  every file is identical. `tests/lazy_logging.rs` (7 tests) and `tests/config_token_split.rs`
  (9 tests) are new. 15 bugs were injected into `would_log`, `log_with`, the level of two wrappers,
  the split indexes, the order of the rest and `advance`: 14 are caught. The survivor replaces the
  move in `advance` by a clone, which is the old code; the results are the same and only the cost
  differs, so no test of results can see it.
- **What is left.** `format_inner` is still 24.9M in release (`PathBuilder::build` 18.7M, the path
  strings of `ValueResolver`, error texts that are needed). The `GeneralAstEnhancer`,
  `QuickFunctionsAstEnhancer` and `QualifiedIdentifierResolver` constructors without an explicit
  manager use `ErrorManager::get_shared_instance()`, so even `DixLoader::new_silent()` writes the
  `[Info] Starting AST enhancement` lines to stderr through the shared manager; not changed,
  because passing the loader's manager would change what a silent loader prints and what the
  shared manager records. A disabled `ErrorManager::log_*` call still takes the manager's lock;
  that was not measured on its own. CI, the seven sibling crates and wasm were not re-run.

### Fixes and Problems: the lexer speed pass

- **What it was.** The release profile of tokenizing `elements_database.mdix` (445 KB, 63,970
  tokens; callgrind, symbols kept): 40.9M instructions in total. Self cost of the scan loop 13.6M;
  `malloc` and `free` 7.2M; `from_utf8` 3.2M (every identifier and number slice was validated
  again); whitespace 4.1M; the `phf` lookup 2.9M (SipHash on every identifier); `get_section_context`
  1.3M (twice per token); `f64` parsing 1.4M. Half of the tokens are punctuation, 27 percent are
  identifiers, 16 percent are decimals.
- **What changed.** See the `lexer.rs` section for the list: first-byte dispatch, `keyword_token`,
  `slice_at`, the whitespace short paths, bulk position updates, in-place number parsing,
  `parse_plain_decimal`, the section-context match and the token vector estimate. The public API is
  unchanged. A bound experiment (identifiers given empty text) showed that allocation is the
  largest part of what is left (about 5.9M of 23.9M), and that a small-text token type would recover
  about 2 percent of a full compile. That token type was built in the next drop: see "Fixes and
  Problems: the lexer allocates less, and is compared with logos".
- **Measured.** Tokenizing the file, release, callgrind: 40,861,206 to 23,907,474 instructions
  (-41.5 percent). Wall-clock for the same call, minimum of 80 runs, three alternating runs of the
  old and the new binary: 3.38, 3.32 and 3.28 ms before, 2.10, 2.31 and 2.05 ms after (about -37
  percent). The full `compile_to_document` of the same file: 294,104,604 to 278,724,107
  instructions (-5.2 percent for this step; -36.1 percent since the start of the speed pass).
- **How it was checked.** `tests/lexer_golden.rs` and `tests/lexer_fast_paths.rs` are new, and both
  were run against the original `lexer.rs` first (they pass there, so what they expect does not
  depend on the new code). Before them, the token streams of 1,190 inputs (the 84 corpus files, edge
  cases and mutations of the corpus files: truncations, deletions, inserted and replaced bytes,
  duplicated spans, invalid UTF-8) were hashed under both strategies and both entry points (4,290
  hashes) and compared with the original: identical. So were 3.06 million generated inputs (every string of up to
  4 bytes over a 40-byte alphabet, up to 3 after `@QUICKFUNCS(` and `@RAW(content -> `, and 300,000
  random ones). `parse_plain_decimal` is compared bit for bit with `str::parse` on 2 million
  generated decimals. 24 bugs were injected into the new code (dispatch classes, the constructor
  test, the symbol range, identifier dashes and columns, two keywords, three whitespace paths, the
  slice, number columns, underscores, dates, the hex color limit, the decimal bounds and sign, two
  section-context spots): 23 are caught; the one that survived guarded something that cannot
  happen (a fraction digit count above 22 after at most 19 digits were read), so the guard was
  removed and the lookup uses `get`.
- **What is not measured.** CI, wasm and the LSP; wall-clock on the machine that runs your
  benchmarks (the numbers above are from a shared 1-vCPU box). `benches/lexer_throughput.rs` was
  not run.

### Fixes and Problems: the lexer allocates less, and is compared with logos

- **What it was.** After the first lexer pass, `malloc`, `free` and the drop of the token vector were
  28 percent of tokenizing `elements_database.mdix` (6.6M of 23.9M instructions, release, callgrind):
  every identifier, string and comment token owned a `String`. A new benchmark (`lexer_vs_logos`) put
  the lexer next to a `logos` lexer for the same tokens (token counts equal on every input): `logos`
  with spans only ran 3.5 to 4.5 times faster, and `logos` made to copy the text of identifiers,
  strings and numbers as DixScript does ran at about the same speed (0.69 to 1.02 of its MB/s).
  The gap was the allocation and the token building, not the scanning.
- **What changed.** `TokenText` replaces `String` in `Identifier`, `String`, `StringSingle`,
  `InterpolatedString` and `Comment` (see its section). Without a feature it is a `String` inside.
  The new `fast-lexer` feature (off by default) keeps text of up to 22 bytes inside the token. A
  string literal without escapes is copied once instead of twice. In `dixscript/src` 131 uses
  were read, 38 `.clone()` calls became `.to_string()` and one `.into_string()`; in `mdix-lsp` 27
  lines changed (`docs/dixscript/lsp.md`). `logos` 0.15 is a dev-dependency (four packages added to
  `Cargo.lock`), with `benches/lexer_vs_logos.rs`, `tests/lexer_logos_parity.rs`,
  `scripts/lexer_throughput_summary.py` and the workflow `.github/workflows/lexer-throughput.yml`;
  `a-validate.yml` runs the test suite with `fast-lexer` too and type-checks it on 1.75.
- **Measured.** Tokenizing the file, release, callgrind: 23,907,436 instructions before; 23,970,625
  with the new type and no feature (+0.26 percent, the cost of the wrapper); 19,121,945 with
  `fast-lexer` (-20.2 percent). The full `compile_to_document`: 278,523,640 without the feature and
  271,813,855 with it (-2.4 percent; the parsers clone tokens too). `lexer_vs_logos`, Criterion on the
  shared 1-vCPU box, back-to-back runs, MB/s of DixScript (default build / `fast-lexer`): 10 KB
  input 155 / 189, 100 KB 153 / 175, 1 MB 147 / 179, `elements_database` 158 / 190, whitespace
  heavy 152 / 233, quickfuncs heavy 77 / 92, comment heavy 271 / 304, string heavy 354 / 347 (long
  strings leave the inline layout). Against `logos` with spans only DixScript runs at 0.22 to 0.29
  of its speed in the default build and 0.27 to 0.40 with `fast-lexer`; against `logos` with owned
  text, 0.69 to 1.02 and 0.72 to 1.12. The absolute figures move by 5 to 10 percent between runs on
  this machine; the ratios move less.
- **How it was checked.** `tests/lexer_golden.rs`, `tests/lexer_fast_paths.rs` and
  `tests/lexer_logos_parity.rs` pass with and without `fast-lexer`; the golden hashes are the ones
  recorded from the original lexer, so the token stream did not move. The unit tests of `TokenText`
  were attacked with 12 injected bugs (inline threshold, a lost text on conversion, equality on
  length only against `TokenText`, `&str` and `String`, `Debug`, `Hash`, `Ord`, `into_string`,
  `to_string`, `Default`) in both layouts: three survived the first test set (equality on length
  only, `== &str` always true, `Default` not empty), tests were added for them, and all are caught
  now. `cargo check -p mdix-lsp --all-targets`, `mdix-java` and `mdix-lua` pass on Rust 1.100;
  `mdix-lsp` could not be checked on 1.75 (it needs `time` 0.3.47).
- **What is left and not measured.** The scan loop itself is about 8M of the 19M instructions, and
  whitespace skipping and identifier scanning another 4.5M; `logos` with spans stays 2.5 to 3.7 times
  faster, because it builds no line, column or text. A token that holds a span instead of text would
  close more of that gap, at the price of a source reference in every consumer of the tokens. CI, wasm
  and the `fast-lexer` build on a machine other than this one were not run; `benches/lexer_throughput.rs`
  was not run.


### Fixes and Problems: the compact lexer, and what line and column tracking costs

- **Problem.** The lexer builds a 72-byte `Token` (with `fast-lexer`) for every token, with owned text,
  a parsed number, a line, a column and a section; `logos` keeps a kind and a span. After the
  speed pass the full scanner was still 2.1 to 3.4 times slower than `logos` with spans on the inputs of
  `lexer_vs_logos` (2.6 to 2.9 times on `elements_database`; two CI runners), and the owner asked for
  logos-level throughput.
- **Fix.** A compact scanner: `Tokenizer::tokenize_compact()` returns a `CompactTokens` stream of
  20-byte `RawToken`s (kind, section, byte span, line, column) for the plain forms, and
  `CompactTokens::to_tokens()` rebuilds exactly what `tokenize()` returns. The forms that are not common
  and plain are scanned by the full scanner and kept as finished tokens. Added on top of the first cut:
  numbers that start with `0` stay compact, the keyword check works on bytes, the loop skips the
  `skip_whitespace` call when no whitespace follows, and `{` is a plain symbol except after
  `content ->` in a raw section.
- **Measured.** Instructions (release, `fast-lexer`, callgrind; `elements_database`, 445,236 bytes, 63,970
  tokens), including 0.65M for process start and reading the file: full scanner 19,281,764 before and
  19,245,185 after (-0.2 percent); compact scanner 12,129,511 as first written and 9,113,620 now (-24.9
  percent, and -52.6 percent against the full scanner); compact followed by `to_tokens` 17,322,193 (-10.0
  percent). Wall-clock is `lexer_vs_logos` on the CI runners (`lexer-throughput.yml`, `fast-lexer`); run 2
  (AMD EPYC 9V74), MB/s:

  | Input | full scanner | compact | compact + `to_tokens` | `logos` spans | `logos` owned | compact / full | compact / `logos` spans |
  |---|---:|---:|---:|---:|---:|---:|---:|
  | small_10kb | 226 | 432 | 207 | 690 | 233 | 1.91 | 0.63 |
  | medium_100kb | 244 | 496 | 232 | 757 | 271 | 2.03 | 0.66 |
  | large_1mb | 264 | 529 | 251 | 807 | 289 | 2.00 | 0.66 |
  | elements_database | 304 | 818 | 298 | 803 | 298 | 2.69 | 1.02 |
  | string_heavy | 477 | 600 | 390 | 1,428 | 714 | 1.26 | 0.42 |
  | comment_heavy | 420 | 1,047 | 415 | 1,405 | 478 | 2.49 | 0.75 |
  | quickfuncs_heavy | 137 | 362 | 134 | 376 | 182 | 2.64 | 0.96 |
  | whitespace_heavy | 296 | 692 | 299 | 825 | 293 | 2.34 | 0.84 |

  Run 3 (Intel Xeon 6973P-C) agrees: every compact / `logos` spans ratio is within 0.10 of the table
  (0.95 on `elements_database`, 0.52 on `string_heavy`). Compact is faster than the full scanner on every
  input, 1.12 to 3.19 times over the two runs (1.12 to 1.26 on `string_heavy`, where a third of the tokens
  still go through the full scanner). Against `logos` with spans, which keeps nothing, it is level on
  `elements_database` (1.02 and 0.95), at 0.96 to 0.98 on `quickfuncs_heavy`, at 0.63 to 0.85 on the other
  generated inputs and at 0.42 to 0.52 on `string_heavy`; against `logos` with owned text it is 1.8 to 3.1
  times faster except on `string_heavy` (0.84 and 1.10). Compact followed by `to_tokens` is between 0.72
  and 1.18 of the full scanner: no gain until the parsers read the compact stream.
- **Where compact still falls back to the full scanner** (share of tokens): dates, `f`-suffixed
  floats, hex colors and timestamps, about 1.9 percent each in the three generated inputs (9.4 percent
  together, the main reason the three generated inputs sit lowest against `logos`); strings with escapes
  or a newline, a third of the tokens of `string_heavy` (compact is 1.1 to 1.3 times the full scanner there);
  scientific notation, 381 tokens of
  `elements_database`. Each is a new `RawKind` and a `to_tokens` arm, not done yet.
- **Found on the way.** (1) The compact scanner as first written made the full scanner 9 percent slower
  (21.08M instructions): with two callers `scan_token` was no longer inlined into `tokenize`. It is
  `#[inline(always)]` now and the compact scanner calls it through a cold wrapper. (2) 26 `fuzz/mut_*`
  files of `oracles/` did not match `oracles/tok_gold.txt` (92 of 4,290 lines). The original lexer
  (commit `827ced9d`, before any speed work) was built and run on those files: it gives the same token
  streams as the current lexer on all 955 valid-UTF-8 inputs, so the lexer had not moved; the recorded
  lines belonged to other versions of the files, and the 92 lines were replaced (the other 235 inputs
  are not UTF-8 and their hashes always matched). (3) The explicit `0x`/`0b` check in the compact
  scanner was dead code, found by bug injection (a letter after the digits already makes the number
  fall back), and was removed. (4) `current as u8` in the full scanner's operator code looked like it
  could mistake a character above U+00FF for an ASCII operator; it cannot, because the lexer casts bytes
  to `char` (a quirk the tests pin), which was checked on `ľ=` against the original lexer.
- **What line and column tracking costs.** On the full scanner, with every line and column update
  removed from the hot paths and the token kinds and sections proven identical by hash: 19.28M to
  17.76M instructions (-7.9 percent), about 3 to 5 percent in wall-clock time (sandbox). Six strategies
  were then compared on a stand-in scanner (`benches/support/line_col_model.rs`) on the two CI runners,
  eight inputs each, so 16 cells per strategy. Change in time against tracking line and column in the
  loop with a 20-byte token (positive is slower):

  | Strategy | range over the 16 cells | slower than tracking in |
  |---|---:|---:|
  | none, 20 B (nothing tracked) | -14.3% to +18.1% | 13 of 16 |
  | none, 12 B (nothing tracked) | -23.2% to +17.2% | 13 of 16 |
  | table of newline offsets, filled by the scan | +4.9% to +26.3% | 16 of 16 |
  | table built by a separate `memchr` pass | -6.8% to +120.6% | 15 of 16 |
  | table, then a position for every token | +36.4% to +76.5% | 16 of 16 |

  Nothing beats tracking line and column in the loop. A table filled by the scan costs 5 to 26 percent
  more; a table built by a separate pass is slower in 15 of 16 cells (114 and 121 percent more on
  `whitespace_heavy`); a position for every token, which is what `to_tokens` needs, costs 36 to 77
  percent more. Not tracking at all is not reliably faster either: slower in 13 of 16 cells, faster only
  on `string_heavy` (both runs) and once on `quickfuncs_heavy`. So the cost of tracking in the loop is
  below what the stand-in can resolve, about 10 points. Earlier runs of the same bench in the sandbox
  had it the other way round (not tracking 8 to 30 percent faster), the 12-byte token swapped places with
  the 20-byte one between two builds, and an instruction count put the table in the scan 10.7 percent
  ahead of tracking while the clock put it behind: a difference between two strategies in the stand-in is
  code layout unless it holds on every runner, and only the table results do. Against the whole compile
  (42 to 46 ms) the question is worth about 0.1 percent. The compact token keeps its line and column.
- **How it was checked.** The 4,290 oracle hashes and the exhaustive set (3.06 million inputs) are
  identical on the full and the compact path, and the compact path equals the full one on every input of
  `tests/lexer_golden.rs`; `tests/lexer_compact.rs` and `tests/lexer_logos_parity.rs` pass; the whole
  suite passes with `fast-lexer` (1,204 passed) and without (1,203 passed), and the lexer tests, the
  keyword unit test and the doctest were run again after the last edits (rustdoc: 32 warnings, as before). 27 guarded mutants
  of the compact code were injected: 23 caught, 1 equivalent, 3 revealed the dead `0x`/`0b` check (see
  `tests/lexer_compact.rs`).
- **Not measured.** Wall-clock on the owner's machine. The compact scanner with a 12-byte token and a
  newline table (only the stand-in was measured, and it found no reason to build it). The compile with the
  parsers on compact tokens (they are not). `benches/lexer_throughput.rs`. The default (non-`fast-lexer`)
  build's wall-clock for the compact scanner.

### Fixes and Problems: strings with escapes in the compact lexer

- **Problem.** A string with an escape was scanned by the full scanner and stored as a finished
  `Token` behind a `RawKind::Rich` entry: 2,000 of the 6,004 tokens of `string_heavy`, the largest
  share of the compact lexer's fall-backs (see the entry "the compact lexer, and what line and column
  tracking costs").
- **Fix.** Two kinds, `RawKind::StringEscaped` and `StringSingleEscaped`; the span is the raw text
  between the quotes, backslashes included. `scan_compact_escaped_string` finds the end the way
  `scan_string_literal` does: a backslash and the byte after it are one unit, a newline before the
  closing quote or a backslash at the very end of the input is an unterminated string and falls back
  to the full scanner. The column grows by the bytes from the opening quote to the closing one, and a
  newline that a backslash skips does not count a line, as in the full scanner. `to_tokens` and the new
  `CompactTokens::string_value` build the text from the span: the source between two backslashes (the
  empty string where it is not valid UTF-8) and each escaped byte, cast to a `char`, through
  `escape_char`, which is now the one table (`process_escape_sequence` calls it). The tests pin the
  quirks this carries over: in `"\é"` the lead byte of `é` becomes `Ã` and the continuation byte
  starts the next piece, which is the empty string.
- **Measured.** Instructions (release, `fast-lexer`, callgrind, 0.65M of process start included; same
  session, the tree before this change against after):

  | Input and entry point | before | after | change |
  |---|---:|---:|---:|
  | `string_heavy`, `tokenize_compact` | 4,827,403 | 2,267,369 | -53.0% |
  | `string_heavy`, compact + `to_tokens` | 6,166,576 | 4,676,094 | -24.2% |
  | `string_heavy`, `tokenize` | 4,661,489 | 4,664,266 | +0.06% |
  | `elements_database`, `tokenize_compact` | 9,081,012 | 9,099,166 | +0.20% |
  | `elements_database`, compact + `to_tokens` | 17,289,579 | 17,369,955 | +0.46% |
  | `elements_database`, `tokenize` | 19,247,149 | 19,249,996 | +0.01% |

  After the change one of the 6,004 tokens of `string_heavy` is `Rich` (the section token). The two
  `elements_database` rows that went up are an input with no escaped string: 18,154 instructions more
  for the compact scanner, about 47 for each of the 386 tokens that still fall back (381 are scientific
  notation, 2 timestamps, 3 section tokens), which now pass through one more call; that should go when
  those forms become compact. The full scanner moved by noise.
- **Found on the way.** Where the code sits decides the cost of the plain forms. Four placements, the
  compact scanner on `elements_database` (9,081,012 before): the escape loop inside the `scan_compact`
  string arm 9,334,310 (+2.8%); a never-inlined helper called from that arm 9,493,764 (+4.5%); the
  helper called from `tokenize_compact` after `scan_compact` had refused 9,446,424 (+4.0%); and the
  whole slow path (the helper, `scan_token_fallback`, the error handling and recovery) moved into a
  never-inlined `compact_slow_path` 9,099,166 (+0.2%). A per-line comparison of the first two showed the
  string arm itself costing the same and the identifier loop and the loop head costing more (+195,675
  and +190,752 instructions): the loop's register use changed, not the work. The last shape is the
  one that stays; the loop holds only the compact path. (Also, for the next person: Cargo here
  fingerprints by file time and not by path, so a second worktree built after the first build
  finished reused its binary until the sources were touched, and the first "baseline" was the new code.)
- **How it was checked.** The 4,290 oracle hashes (the full and the compact path) equal
  `oracles/tok_gold.txt` and the exhaustive set (`tokexh 4 300000`) equals `oracles/exh_old.txt` on
  both; `tests/lexer_compact.rs` (12 tests), `lexer_golden`, `lexer_logos_parity` and
  `lexer_fast_paths` pass; the whole suite passes with `fast-lexer` (1,209 passed) and without (1,208
  passed), 0 failed, 35 ignored; library warnings 118 and rustdoc warnings 32, as before. 15 guarded
  mutants of the new code (the end search, the pair skip, the column, the position, the span start,
  the kind, the unescape pieces, the escape skip, `string_value`) and a control run: 14 caught, 1
  equivalent (not resetting `recovery_attempts` after an escaped string, which changes nothing because
  the counter restarts from 1 whenever the error position moves and a string always moves it). One
  guard (a span that ends in a backslash) survived at first because no scanner output reaches it; a
  test now pins it and the mutant is caught.
- **Not measured.** Wall-clock: no `lexer_vs_logos` run and no CI run for this step, so the table
  above is instruction counts only and says nothing about the 0.42 to 0.52 of `logos` the compact
  scanner had on `string_heavy`. Instruction counts without `fast-lexer`. Still falling back to the full
  scanner: dates, `f`-suffixed floats, hex colors, timestamps, scientific notation, block comments,
  backtick and `$` strings.

### Fixes and Problems: numbers, dates and colors in the compact lexer

- **Problem.** After strings with escapes the forms that still went through the full scanner and were
  stored as a finished `Token` behind a `RawKind::Rich` entry were `f`-suffixed floats, exponent
  numbers, dates, timestamps and hex colors: about 7.5 percent of the tokens of the generated inputs
  (`small_10kb` to `large_1mb`) and 381 scientific-notation tokens of `elements_database`.
- **Fix.** Five kinds, `RawKind::Float`, `ScientificNotation`, `Date`, `Timestamp` and `HexColor`, and
  three scanners, `scan_compact_number_forms`, `scan_compact_date` and `scan_compact_hex_color`, which
  `compact_slow_path` calls for a token `scan_compact` refused (a digit, a `-` and a digit, a `#`), so
  the loop that runs for every token is the one it was. They follow the full scanner's loop shape by
  shape (see the compact.rs section): a hex color is the `#` and up to eight hex digits, as
  `scan_hex_color`; a date is three groups of digits and two dashes; a timestamp adds `T`, three
  groups with colons, an optional fraction and `Z` or a zone with a colon; a float suffix is taken
  whatever follows it, as `create_numeric_token` does. Every shape the full scanner would read
  differently, or read past, is `None`.
- **Measured.** Instructions (release, `fast-lexer`, callgrind, same session, the tree before this
  change against after; 0.65M of process start included):

  | Input and entry point | before | after | change |
  |---|---:|---:|---:|
  | `small_10kb`, `tokenize_compact` | 789,555 | 711,224 | -9.9% |
  | `medium_100kb`, `tokenize_compact` | 3,439,730 | 2,874,655 | -16.4% |
  | `large_1mb`, `tokenize_compact` | 30,152,954 | 25,094,704 | -16.8% |
  | `elements_database`, `tokenize_compact` | 9,095,806 | 8,916,653 | -2.0% |
  | `string_heavy`, `tokenize_compact` | 2,264,371 | 2,272,005 | +0.3% |
  | `comment_heavy`, `tokenize_compact` | 2,272,678 | 2,274,028 | +0.1% |
  | `quickfuncs_heavy`, `tokenize_compact` | 2,150,360 | 2,150,524 | +0.0% |
  | `whitespace_heavy`, `tokenize_compact` | 1,580,096 | 1,580,168 | +0.0% |
  | `small_10kb`, compact + `to_tokens` | 985,598 | 901,997 | -8.5% |
  | `medium_100kb`, compact + `to_tokens` | 5,242,912 | 4,696,279 | -10.4% |
  | `large_1mb`, compact + `to_tokens` | 48,034,615 | 43,180,056 | -10.1% |
  | `elements_database`, compact + `to_tokens` | 17,366,585 | 17,151,342 | -1.2% |
  | `string_heavy`, compact + `to_tokens` | 4,672,672 | 4,667,118 | -0.1% |
  | `comment_heavy`, compact + `to_tokens` | 4,133,959 | 4,108,941 | -0.6% |
  | `quickfuncs_heavy`, compact + `to_tokens` | 3,404,833 | 3,377,929 | -0.8% |
  | `whitespace_heavy`, compact + `to_tokens` | 2,282,883 | 2,268,988 | -0.6% |

  Tokens still stored as `Rich` (the section tokens, and the 200 block comments of `comment_heavy`):

  | Input | before | after |
  |---|---:|---:|
  | `small_10kb` | 104 of 1,420 | 4 of 1,420 |
  | `medium_100kb` | 1,004 of 13,345 | 4 of 13,345 |
  | `large_1mb` | 10,004 of 132,595 | 4 of 132,595 |
  | `elements_database` | 386 of 63,971 | 3 of 63,971 |
  | `string_heavy` | 1 of 6,004 | 1 of 6,004 |
  | `comment_heavy` | 201 of 8,204 | 201 of 8,204 |
  | `quickfuncs_heavy` | 2 of 11,810 | 2 of 11,810 |
  | `whitespace_heavy` | 1 of 6,004 | 1 of 6,004 |

  The full scanner (`tokenize`) moved by noise (`elements_database` 19,249,996 to 19,249,445,
  `string_heavy` 4,664,266 to 4,663,781). The four inputs where `tokenize_compact` went up (0.34
  percent at most) have no form of this step: they pay the larger dispatch in `compact_slow_path`,
  about 4 instructions for each of the 2,000 escaped strings of `string_heavy` (+7,634) and under 200
  instructions in all for the section tokens of the other three.
- **Wall-clock of the previous step, from CI.** `lexer-throughput.yml` run 5 (Intel Xeon 6973P-C, 4
  vCPU, `fast-lexer`), after strings with escapes and before this step, in MB/s (full scanner, compact,
  compact + `to_tokens`, logos spans, logos owned): `small_10kb` 253, 475, 239, 818, 248; `medium_100kb`
  310, 549, 267, 892, 284; `large_1mb` 287, 588, 268, 841, 283; `elements_database` 299, 907, 296, 915,
  282; `string_heavy` 557, 2,022, 646, 1,089, 610; `comment_heavy` 467, 1,267, 468, 1,625, 440;
  `quickfuncs_heavy` 145, 465, 170, 458, 185; `whitespace_heavy` 371, 768, 369, 934, 279. Compact
  against logos spans: 0.58, 0.62, 0.70, 0.99, 1.86, 0.78, 1.02, 0.82. `string_heavy` went from 0.42 to
  0.52 of logos spans to 1.86 times it. One runner; run 6 of the same workflow (Xeon Platinum 8573C,
  after the next step) gives 1.25: see the entry "block comments, backtick strings and `$` strings".
- **How it was checked.** The 4,290 oracle hashes (full and compact path) equal `oracles/tok_gold.txt`
  and the exhaustive set (`tokexh 4 300000`) equals `oracles/exh_old.txt` on both (run again on the final sources after the mutation runs); the four
  lexer test files pass (`tests/lexer_compact.rs`, 19 tests); the whole suite passes with `fast-lexer`
  (1,216 passed, 0 failed, 35 ignored) and without (1,215 passed, 0 failed, 35 ignored). 30 guarded mutants of the new scanners and `to_tokens` (the hex digit
  count and column, a negative sign, the dot rule, the exponent letter, sign, digits and what follows
  it, the suffix letter, position and column, the date's dashes and column, the fraction, the `Z`, the
  zone's colon and each byte after a zone, a `T` or `.` after the seconds, the kind of a timestamp, and
  three `to_tokens` arms) and a control run: 28 caught, every one by the named cases (none needed the
  sweeps), and 2 equivalent: taking a `.` with no digit after the seconds, and a zone with no colon,
  give what the full scanner gives, so they are correct extensions that this step leaves out on purpose.
- **Not measured.** Wall-clock for this step: the table above is instruction counts only; run 6 of `lexer-throughput.yml`
  is in the entry "block comments, backtick strings and `$` strings". Instruction
  counts without `fast-lexer`. Still stored as `Rich`: sections, block comments, backtick and `$`
  strings, hex and binary numbers, `L`-suffixed and underscore numbers, `b:(` constructors, raw
  blocks, and every error.

### Fixes and Problems: block comments, backtick strings and `$` strings in the compact lexer

- **Problem.** The next largest forms still stored as `Rich` were the block comment (200 of the 8,204
  tokens of `comment_heavy`), the backtick string and the `$` string of a section that allows one.
- **Fix.** `scan_compact_block_comment`, `scan_compact_raw_string` and
  `scan_compact_interpolated_string`, called from `compact_slow_path` for a `/` followed by `*`, a
  backtick, and a `$` followed by a quote in QuickFuncs, Imports or DLM. A block comment is a
  `RawKind::Comment` and a backtick string a `RawKind::String` (the token types the full scanner
  gives them, so no new kind); a `$` string is the new `RawKind::InterpolatedString`, with
  `CompactTokens::interpolated_text` (and `string_value`) building its text. Line, column, the end of
  the token and what makes a form fall back are in the compact.rs section.
- **Measured.** Instructions (release, `fast-lexer`, callgrind, same session, the tree before this
  change against after; 0.65M of process start included):

  | Input and entry point | before | after | change |
  |---|---:|---:|---:|
  | `small_10kb`, `tokenize_compact` | 713,860 | 714,386 | +0.1% |
  | `medium_100kb`, `tokenize_compact` | 2,877,509 | 2,882,038 | +0.2% |
  | `large_1mb`, `tokenize_compact` | 25,097,840 | 25,142,673 | +0.2% |
  | `elements_database`, `tokenize_compact` | 8,919,407 | 8,921,836 | +0.0% |
  | `string_heavy`, `tokenize_compact` | 2,274,875 | 2,278,844 | +0.2% |
  | `comment_heavy`, `tokenize_compact` | 2,276,826 | 2,158,396 | -5.2% |
  | `quickfuncs_heavy`, `tokenize_compact` | 2,152,884 | 2,153,053 | +0.0% |
  | `whitespace_heavy`, `tokenize_compact` | 1,582,910 | 1,582,947 | +0.0% |
  | `small_10kb`, compact + `to_tokens` | 904,741 | 905,358 | +0.1% |
  | `medium_100kb`, compact + `to_tokens` | 4,699,125 | 4,702,521 | +0.1% |
  | `large_1mb`, compact + `to_tokens` | 43,182,683 | 43,208,461 | +0.1% |
  | `elements_database`, compact + `to_tokens` | 17,154,074 | 17,156,117 | +0.0% |
  | `string_heavy`, compact + `to_tokens` | 4,669,530 | 4,679,635 | +0.2% |
  | `comment_heavy`, compact + `to_tokens` | 4,111,691 | 3,992,534 | -2.9% |
  | `quickfuncs_heavy`, compact + `to_tokens` | 3,380,733 | 3,380,094 | -0.0% |
  | `whitespace_heavy`, compact + `to_tokens` | 2,271,898 | 2,270,745 | -0.1% |

  Tokens still stored as `Rich` (the section tokens):

  | Input | before | after |
  |---|---:|---:|
  | `small_10kb` | 4 of 1,420 | 4 of 1,420 |
  | `medium_100kb` | 4 of 13,345 | 4 of 13,345 |
  | `large_1mb` | 4 of 132,595 | 4 of 132,595 |
  | `elements_database` | 3 of 63,971 | 3 of 63,971 |
  | `string_heavy` | 1 of 6,004 | 1 of 6,004 |
  | `comment_heavy` | 201 of 8,204 | 1 of 8,204 |
  | `quickfuncs_heavy` | 2 of 11,810 | 2 of 11,810 |
  | `whitespace_heavy` | 1 of 6,004 | 1 of 6,004 |

  The full scanner moved by noise (`large_1mb` 48,717,547 to 48,717,672). The inputs with none of the
  three forms went up by 0.0 to 0.2 percent, and the cause is exact: the loop in `tokenize_compact`
  costs the same (13,467,551 instructions on `large_1mb`, before and after) and `compact_slow_path`
  is called 10,004 times there and costs 4.5 instructions more per call (+45,016), the dispatch on
  the first byte having three more arms.
- **Wall-clock from CI, and why `string_heavy` is ahead of logos.** Run 6 (`lexer-throughput.yml`,
  Intel Xeon Platinum 8573C, 4 vCPU, `fast-lexer`, the tree of the previous step) in MB/s (full
  scanner, compact, compact + `to_tokens`, logos spans, logos owned): `small_10kb` 211, 499, 193, 633,
  175; `medium_100kb` 227, 549, 212, 696, 197; `large_1mb` 227, 591, 217, 747, 211;
  `elements_database` 241, 674, 233, 684, 210; `string_heavy` 448, 1,475, 434, 1,177, 507;
  `comment_heavy` 351, 959, 318, 1,220, 317; `quickfuncs_heavy` 113, 333, 115, 357, 143;
  `whitespace_heavy` 276, 662, 261, 741, 193. Compact against logos spans: 0.79, 0.79, 0.79, 0.98,
  1.25, 0.79, 0.93, 0.89; the full scanner against logos with owned text: 1.21, 1.15, 1.08, 1.14,
  0.88, 1.11, 0.79, 1.43. `string_heavy` is the only input where compact is ahead of logos spans,
  and that is the input, not the lexer: its tokens are about 55-byte strings, the logos rule in the
  bench is the plain regex `"([^"\\\n]|\\.)*"` (a state machine that, as far as is known, steps one
  byte at a time), and compact finds the end of a string with `memchr3`, which skips 16 to 32 bytes
  a step. The comparison also gives compact more work than logos (a 20-byte token with line, column
  and section against a count). A logos callback that searches with `memchr` would probably close
  the gap; it was not tried. The margin depends on the CPU: run 5 (Xeon 6973P-C, before the previous
  step) gave 1.86 on this input, run 6 gives 1.25; compact fell from 2,022 to 1,475 MB/s while logos
  rose from 1,089 to 1,177. The instruction count of `string_heavy` moved by 0.3 percent between the
  two trees, so the code is unlikely to be the cause, but it was not run on both trees on one
  runner. Compact against logos spans on `small_10kb`, `medium_100kb` and `large_1mb` went from 0.58,
  0.62 and 0.70 (run 5) to 0.79 (run 6), the effect of numbers, dates and colors; those ratios are
  from two different runners. The swings on `quickfuncs_heavy` (1.02 to 0.93) and `whitespace_heavy`
  (0.82 to 0.89) are runner noise: their instruction counts moved by 0.01 and 0.005 percent.
- **How it was checked.** The 4,290 oracle hashes (full and compact path) equal `oracles/tok_gold.txt`
  and the exhaustive set (`tokexh 4 300000`) equals `oracles/exh_old.txt` on both; the four lexer
  test files pass (`tests/lexer_compact.rs`, 24 tests); the whole suite passes with `fast-lexer`
  (1,221 passed, 0 failed, 35 ignored) and without (1,220 passed, 0 failed, 35 ignored). 23 guarded mutants (the end of a block comment, its line, column
  and position, the same for a backtick string and its kind, an interpolated string's brace depth,
  brace opening, escape skip, line, column and position, the section check, and the text it builds:
  escapes, the byte-to-`char` cast, the guard, `string_value` and the kind in `to_tokens`) and a
  control run: all 23 caught, every one by the named cases (none needed the sweeps).
- **Not measured.** Wall-clock for this step. The payoff of backtick strings and `$` strings: no
  bench input has either (the `Rich` counts above are unchanged for every input but `comment_heavy`),
  so they are tested for equality with the full scanner and not measured. Instruction counts without
  `fast-lexer`. Still stored as `Rich`: sections, hex and binary numbers, `L`-suffixed and underscore
  numbers, `b:(` constructors, raw blocks, every unterminated block comment, backtick string or `$`
  string, and every error.

### Fixes and Problems: radix and long numbers, constructors and sections in the compact lexer

- **Problem.** What the compact lexer still stored as `Rich` in the repo's own 84 `.mdix` files
  (134,527 tokens) was 466 tokens, 0.35 percent: the section headers (about 290), the prefixed
  constructors (151: 127 `t:`, 12 `b:`, 12 `r:`) and about 24 numbers (hex, and decimals with ten
  digits or more, `_` separators or an `L`). There are no arrays among them: `[`, `]` and `,` are
  plain symbols and were compact from the start. The files have no binary literal, no `L` suffix and
  no raw block, and ten hex numbers.
- **Fix.** Eleven kinds (`Long`, `IntegerWide`, `DoubleSeparated`, `HexInteger`, `HexLong`,
  `BinaryInteger`, `BinaryLong`, `BlobConstructor`, `TupleConstructor`, `RegexConstructor`,
  `Section`) and the scanners `scan_compact_radix`, `scan_compact_constructor` and
  `scan_compact_section`, with `scan_compact_number_forms` taking long numbers and `_` separators.
  What each takes, and what it leaves to the full scanner, is in the compact.rs section. Raw
  content blocks are left on purpose (same section).
- **Measured.** Instructions (release, `fast-lexer`, callgrind, same session, the tree before this
  change against after; 0.65M of process start included):

  | Input and entry point | before | after | change |
  |---|---:|---:|---:|
  | `small_10kb`, `tokenize_compact` | 711,604 | 710,046 | -0.2% |
  | `medium_100kb`, `tokenize_compact` | 2,879,271 | 2,872,185 | -0.2% |
  | `large_1mb`, `tokenize_compact` | 25,139,836 | 25,115,510 | -0.1% |
  | `elements_database`, `tokenize_compact` | 8,918,893 | 8,892,516 | -0.3% |
  | `string_heavy`, `tokenize_compact` | 2,276,181 | 2,289,886 | +0.6% |
  | `comment_heavy`, `tokenize_compact` | 2,155,649 | 2,152,466 | -0.1% |
  | `quickfuncs_heavy`, `tokenize_compact` | 2,150,228 | 2,129,667 | -1.0% |
  | `whitespace_heavy`, `tokenize_compact` | 1,580,266 | 1,576,757 | -0.2% |
  | `small_10kb`, compact + `to_tokens` | 902,617 | 900,112 | -0.3% |
  | `medium_100kb`, compact + `to_tokens` | 4,699,726 | 4,682,804 | -0.4% |
  | `large_1mb`, compact + `to_tokens` | 43,205,840 | 43,063,715 | -0.3% |
  | `elements_database`, compact + `to_tokens` | 17,153,407 | 17,042,124 | -0.6% |
  | `string_heavy`, compact + `to_tokens` | 4,676,784 | 4,688,368 | +0.2% |
  | `comment_heavy`, compact + `to_tokens` | 3,989,718 | 3,982,356 | -0.2% |
  | `quickfuncs_heavy`, compact + `to_tokens` | 3,377,431 | 3,331,111 | -1.4% |
  | `whitespace_heavy`, compact + `to_tokens` | 2,267,952 | 2,260,437 | -0.3% |

  Tokens stored as `Rich` on the bench inputs, before and after (the section headers were all of
  them):

  | Input | before | after |
  |---|---:|---:|
  | `small_10kb` | 4 of 1,420 | 0 of 1,420 |
  | `medium_100kb` | 4 of 13,345 | 0 of 13,345 |
  | `large_1mb` | 4 of 132,595 | 0 of 132,595 |
  | `elements_database` | 3 of 63,971 | 0 of 63,971 |
  | `string_heavy` | 1 of 6,004 | 0 of 6,004 |
  | `comment_heavy` | 1 of 8,204 | 0 of 8,204 |
  | `quickfuncs_heavy` | 2 of 11,810 | 0 of 11,810 |
  | `whitespace_heavy` | 1 of 6,004 | 0 of 6,004 |

  On the repo's 84 real `.mdix` files the `Rich` tokens go from 466 of 134,527 to 1 (an integer).
  The full scanner (`tokenize`) moved by noise (`elements_database` 19,246,723 to 19,246,674).
  `string_heavy` went up by 0.6 percent: its 2,000 escaped strings pay about 7 instructions each for
  the dispatch in `compact_slow_path`, which has more arms.
- **Found on the way.** Four things, each cost something before it was understood. (1) The
  metadata first looked at every raw token for sections, 64,000 of them on `elements_database`
  (+4.6 percent); the scanner now keeps the log. (2) The full scanner went up by 0.5 percent without
  a line of it changing, because a helper gained a second caller and stopped being inlined (see
  the lexer.rs section); a struct field that I suspected first was not the cause. (3) A digit-run
  closure was compiled as a call (+2.5 percent). (4) A second caller of `parse_plain_decimal` moved
  the full scanner by 1.2 to 3.8 percent (`tokenize` on every bench input), found only because a
  misplaced attribute had been hiding it: when I put the doc comment and `#[inline]` of that
  function back where they belong (they had landed on a helper I inserted above it, which also
  raised the library warnings from 118 to 120), the numbers moved. And a bug of mine, found by an older sweep and not
  by a test written for it: `1.1_1-` was taken as a decimal, where the full scanner reads a dash
  after a fraction as the first dash of a date; the sweep caught it and named cases now pin it.
- **Wall-clock from CI, run 7** (`lexer-throughput.yml`, AMD EPYC 9V74, 4 vCPU, `fast-lexer`; the tree
  of the numbers-dates-colors step, because the comments-strings archive had been uploaded to `.mdix/`
  and not to `.mdix/replacements/` and was not applied), in MB/s (full scanner, compact, compact +
  `to_tokens`, logos spans, logos owned): `small_10kb` 224, 607, 231, 690, 229; `medium_100kb` 237,
  661, 245, 762, 264; `large_1mb` 257, 704, 267, 810, 286; `elements_database` 298, 883, 290, 790,
  291; `string_heavy` 472, 1,524, 562, 1,330, 664; `comment_heavy` 418, 1,097, 411, 1,382, 459;
  `quickfuncs_heavy` 127, 378, 127, 378, 167; `whitespace_heavy` 296, 721, 286, 833, 279. Compact
  against logos spans: 0.88, 0.87, 0.87, 1.12, 1.15, 0.79, 1.00, 0.87; the full scanner against logos
  with owned text: 0.98, 0.90, 0.90, 1.02, 0.71, 0.91, 0.76, 1.06. `string_heavy` is 1.15 here, 1.25
  on run 6 and 1.86 on run 5, three CPUs.
- **How it was checked.** The 4,290 oracle hashes (full and compact path) equal `oracles/tok_gold.txt`
  and the exhaustive set (`tokexh 4 300000`) equals `oracles/exh_old.txt` on both (run again on the final sources); the four
  lexer test files pass (`tests/lexer_compact.rs`, 31 tests); the whole suite passes with
  `fast-lexer` (1,228 passed, 0 failed, 35 ignored) and without (1,227 passed, 0 failed, 35 ignored). 34 guarded mutants (the radix digits and
  underscores, the suffix guard, validity, kinds, end, column and span; the separator between digits
  and its bounds, a date after a separator, a dash or a separator after a fraction, the `L` guard,
  position and column, the kind of a wide integer; a constructor's type, kind, line, column, section,
  push and width; a section's update, log and field; and `to_tokens`: the `i32` limit, the suffix,
  the separator strip, the section and constructor kinds) and a control run: 31 caught, and
  3 equivalent: `radix_bin2` (a `2` in a binary run, which the parse that validates the
  literal rejects, so the token falls back), `num_us_digit` (a `_` not followed by a digit: the full
  scanner takes it too, so it is a correct extension left out on purpose) and `sec_field` (the
  section a header token carries is `current_section` after `update_section_context` has moved it,
  the same value). The campaign ran before the last three edits (the doc comment and `#[inline]` of
  `parse_plain_decimal` put back where they belong, an unused variable, and the `DoubleSeparated`
  arm of `to_tokens`, which now calls `number`): the mutant `tok_dbl_nostrip` was written for the arm
  that no longer exists, and the new arm is covered by the tests and the oracle, not by a mutant.
- **Not measured.** Wall-clock for this step. Hex-heavy inputs: the repo's files have ten hex numbers,
  so the gain on files such as the owner's `mxui` and `msx` is not measured; the bench takes its
  inputs from code, and logos has no rule for constructors. Instruction counts without
  `fast-lexer`. Still stored as `Rich`: raw content blocks, every unterminated block comment,
  backtick string or `$` string, numbers of the shapes left to the full scanner (an exponent with no
  digit, an `_` anywhere but between digits), and every error.

### Fixes and Problems: `to_tokens` was 10 to 25 percent slower after the rare forms went compact

- **Problem.** After the compact scanner took every form the repo's files use, wall-clock for
  `CompactTokens::to_tokens` (the route that builds the same tokens as `tokenize`) was 10 to 25
  percent above the tree from before that work (commit 02d5a9dc), while the instruction count had
  gone down by 0.2 to 1.4 percent. On CI the route compact plus `to_tokens` was 0.78 to 1.00 of the
  full scanner. Slice B (the compile pipeline reading the compact stream) builds full tokens with
  this same work, so the loss had to go first. The arms that run for most tokens were not touched
  by that work: only arms were added to the same match.
- **Cause.** Every arm produced a `TokenType` and one `out.push(Token::new(token_type, ...))` after
  the match copied it into the vector. With about a dozen more arms (string allocation, generic
  number parsing, radix numbers, constructors, sections) the compiler kept that temporary in a stack
  slot and copied it for every token, including the plain ones: on `elements_database` 99 percent of
  the tokens are symbols, identifiers, decimals, integers, strings and comments, and the loss was
  still 11 percent there, so it is not the work of the rare arms.
- **Fix.** A local macro `emit!` inside the loop pushes the token, and each arm calls it, so each
  arm writes its token where it belongs. The `Rich` arm pushes the stored token. No cold function and
  no `_` arm. Six variants of `to_tokens` were compiled into one binary, run interleaved (rotated
  each iteration) and compared; `to_tokens` time as a fraction of the unchanged version, best of
  three processes, over the six inputs below:

  | Variant | Fraction of before |
  |---|---:|
  | The 14 common kinds in the hot match, the rest in an `#[inline(never)]` function, shared push | 0.89 to 0.94 |
  | The kinds the old tree had in the hot match, only the newer ones in a cold function, shared push | 1.00 to 1.01 |
  | The whole conversion of one token in an `#[inline(never)]` function | 0.91 to 0.97 |
  | The first variant with `Symbol` and `Identifier` tested before the match | 0.90 to 0.93 |
  | Per-arm push, rare kinds in a cold function | 0.79 to 0.95 |
  | Per-arm push, a wider hot set (7 kinds more, or 6 kinds more) | 0.77 to 0.88 |
  | **Per-arm push, every arm inline (shipped)** | **0.77 to 0.89** |

- **Measured.** Wall-clock, release with LTO off, `fast-lexer`, one shared 1-vCPU machine, best
  median of three alternating runs, microseconds for `to_tokens` alone, the tree from before the
  rare forms (02d5a9dc), the tree before this change, and this change:

  | Input | before the rare forms | before this change | this change | compact plus `to_tokens` over full scanner, before and after |
  |---|---:|---:|---:|---:|
  | `small_10kb` | 19.1 | 22.1 | 19.0 | 0.79, 0.72 |
  | `medium_100kb` | 135.8 | 162.8 | 132.8 | 1.01, 0.89 |
  | `large_1mb` | 1,457 | 1,752 | 1,425 | 0.89, 0.81 |
  | `elements_database` | 720 | 809 | 688 | 0.94, 0.85 |
  | `string_heavy` | 185 | 205 | 182 | 1.55, 1.41 |
  | `quickfuncs_heavy` | 109 | 135 | 115 | 0.87, 0.80 |

  `to_tokens` is 11 to 19 percent faster than before this change, and within 6 percent of the tree
  from before the rare forms (below it on five inputs, 6 percent above on `quickfuncs_heavy`). The
  full scanner and `tokenize_compact` did not move (within 3 percent). On `string_heavy`, `to_tokens`
  alone takes about as long as the whole full scanner: the cost there is building the `String` of
  every escaped string, which both routes do.
- **How it was checked.** The 4,290 oracle hashes through `tokenize_compact().to_tokens()` and
  through `tokenize` equal `oracles/tok_gold.txt`, and `tokexh 4 300000` equals `oracles/exh_old.txt`.
  The four lexer test files pass (`lexer_compact` 31, `lexer_golden` 1, `lexer_logos_parity` 6,
  `lexer_fast_paths` 7). The whole suite without `fast-lexer`: 1,194 passed, 0 failed, 9 ignored,
  and 33 doctests passed, 26 ignored. With `fast-lexer` the same targets passed, except that
  `dix_data_document` failed in 4 of 13 runs of that target: `Enum.getValues` returns the keys
  of a `std` `HashMap`, whose order changes from run to run, and the test only skips files whose
  result differs between two compiles in a row, which two runs agree on by chance for a short array.
  It has nothing to do with the lexer (nothing outside the tokenizer calls `to_tokens`) and it passed
  in the other nine runs. Lib warnings 118 and rustdoc warnings 32, as before. 77 guarded mutants (the output
  of each of the 33 kinds replaced; the radix and long flags, the number kinds, the operator tables,
  the constructor, date and string kinds; line and column swapped, the section field, the `Rich`
  entry dropped or doubled, the end of file dropped, and the two lists of the result) and a control
  run: 75 caught by the oracle, 1 (`hexlong_int`: an `L` hex number as an `Integer`, no file in the
  corpus has one) caught by `hex_and_binary_numbers`, and 1 not caught: `drop_sc`. `static_calls`
  is only filled in the testing analysis, where `tokenize_compact` returns the full scanner's result
  and `to_tokens` passes the list through; no test or oracle input goes through that mode, and that
  line was not changed here.
- **On CI.** Runs 10 (`runners=linux-x64 repeat=3`) and 11 (`runners=all`) of `lexer-throughput.yml`,
  both on commit 8364fd6, which has this change. Speed of compact plus `to_tokens` over the full
  scanner, the range over the eight inputs (before this change, run 9: 0.78 to 1.00 on three x64
  CPUs):

  | Runner (CPU) | Range |
  |---|---:|
  | x64, Xeon Platinum 8573C | 1.02 to 1.15 |
  | x64, Xeon 6975P-C (two runs) | 1.02 to 1.15 and 1.03 to 1.14 |
  | x64, EPYC 9V74 | 1.06 to 1.16 |
  | arm64, Neoverse-N2 | 1.14 to 1.27 |
  | macOS x64, i7-8700B | 0.94 to 1.84, too noisy to read |

  The Xeon 6975P-C ran in both runs and agrees within 0.01 on every input. The gain is smaller than
  the timer above gives for `to_tokens` alone; the criterion bench also times the drop of the
  result, which the timer does not (not separated out). The compact scan itself did not move.
- **Not measured.** Instruction counts for this step. Hex-heavy inputs (the bench has one now, with
  no CI number yet). The numbers of the Windows legs. Whether the `quickfuncs_heavy` remainder
  (6 percent) is layout or work.

### Fixes and Problems: hex and binary numbers cost about 30 ns each in the compact scan

- **Problem.** The first run of the `hex_heavy` input on CI (run 12; 114 KB, 12,003 tokens, a third
  of them hex or binary numbers or colors) put the compact scan at 0.52 of `logos` (spans) on x64
  (EPYC 9V45), 0.41 on arm64 and 0.84 on macOS x64, against 0.8 to 1.2 for the other inputs on x64,
  and compact plus `to_tokens` at 0.94 of the full scanner on x64. In the sandbox a hex token took
  about 30 ns in the compact scan and a plain one about 5 ns.
- **Cause.** callgrind on `hex_heavy`: `core::num::from_str_radix` and the search for `_` were 19
  percent of the instructions of compact plus `to_tokens` (the scanner called it to check that the
  digits fit an `i64`, and `to_tokens` called it again to get the value, each time on a copy of the
  text), and `scan_compact_radix` was 7 percent.
- **Fix.** `scan_compact_radix` skips the call for a run of at most 15 hex digits or 63 binary digits
  that does not start with `_` (such a run always fits), and `to_tokens` sums the digits in a checked
  loop (`parse_radix` in `compact.rs`). No change to `scan_compact`, the loop in `tokenize_compact`
  or the full scanner.
- **Measured.** Wall-clock, release with LTO off, `fast-lexer`, one shared 1-vCPU machine, best
  median of three alternating runs, microseconds, before and after: on `hex_heavy` the compact scan
  272.3 and 148.4, `to_tokens` 298.2 and 150.1. On the other thirteen inputs (the eight of the bench
  and the five files in `benches/fixtures/lexer/`) the compact scan and `to_tokens` are within 2
  percent, which is inside what moving the code does (below). callgrind, instructions before and
  after: `hex_heavy` `tokenize_compact` 4,678,902 and 3,619,372 (-22.6 percent), with `to_tokens`
  8,389,592 and 5,798,472 (-30.9 percent); `elements_database`, `msx_all` and `small_10kb` within
  0.02 percent in both modes, and `tokenize` within 0.01 percent on all four inputs checked. The
  full scanner's time on `hex_heavy` also read 15 percent lower in the timer, which its identical
  instruction count says is the order of the timer's loops (the allocator), not the change.
- **Tried and not kept.** Calling `scan_compact_radix` and `scan_compact_hex_color` straight from
  `scan_compact` (for `0x`, `0b` and `#`), which skips the detour through `compact_slow_path`:
  `hex_heavy` compact 149.1 to 132.9 microseconds (-11 percent) and -10.7 percent instructions, but
  the instruction count of the compact scan rose elsewhere (+4.5 percent on `elements_database`, +3.1
  on `msx_all`, +3.0 on `quickfuncs_heavy`, +0.8 on `small_10kb`), and on `msx_all`, a real file, the
  wall-clock was 2.2 percent worse. A control that only moves the code (the same tree with a function
  nothing calls, same instruction counts) moved the compact scan by -3.1 to +3.6 percent, so the
  -4 to -7 percent on the generated inputs is above the noise, but a hot loop that executes more
  instructions on real files is not worth 4 ns on a hex token. Left out.
- **Real files.** The five files in `benches/fixtures/lexer/` have no `0x` or binary number, only 469
  bare `#rrggbb` colors (1.4 percent of the tokens of `msx_all`), so this change does nothing for them:
  the compact scan of `msx_all` is 310 microseconds before and after.
- **How it was checked.** The oracles through `tokenize_compact().to_tokens()` and `tokenize` equal
  the recorded hashes (`tokhash` 4,290 lines, `tokexh 4 300000` 14 lines, no difference). The four
  lexer test files pass; `hex_and_binary_numbers` got fifteen names on both sides of the 15 digit line,
  nine edge binaries around 63 digits and a generated sweep of about 10,000 literals (run lengths 0 to
  20 hex or 66 binary digits, four shapes, `_` first, in the middle, last or none, with and without
  `L`), each checked against the full scanner. Whole suite with `fast-lexer`: 53 targets, 1,197
  passed, 0 failed, 9 ignored, and 33 doctests passed; without it, 1,196 passed. Lib warnings 118 and
  rustdoc warnings 32, as before. Sixteen guarded mutants: ten caught (both limits, the `_` and empty
  run guards, the digit values, `_` as an error, a wrong multiplier, a lost result), six that give the
  same output: a smaller limit and a check that is never skipped (the exact check gives the same
  answer), an exact check one byte longer (it can only fail, and a failure takes the full scanner), and
  three guards for inputs the scanner cannot hand over (a digit outside the radix, no digit, a value
  that overflows).
- **On CI.** Run 13 of `lexer-throughput.yml` (commit 7d1479d). The runners were other CPUs than in
  run 12 (x64 EPYC 7763 and not 9V45, arm64 Neoverse-V3 and not N2), so the ratios inside a run are
  compared and not the MB/s. On `hex_heavy`, compact over the full scanner, run 12 and run 13: x64
  2.24 and 3.16, arm64 2.66 and 3.16, macOS x64 2.75 and 3.22 (the other eight inputs of each leg are
  between 2.3 and 3.5 on x64, 2.3 and 3.2 on arm64); compact plus `to_tokens` over the full scanner:
  x64 0.94 and 1.46, arm64 1.22 and 1.51, macOS x64 1.06 and 1.52 (the other inputs 1.0 to 1.2 on
  x64 and arm64). `hex_heavy` went from the weakest input on both ratios to the strongest. Against
  `logos` (spans) it is still the lowest input on x64 and arm64 (0.66 and 0.68; `logos` is itself
  fast on hex), and 1.04 on macOS x64.
- **Not measured.** The cost of a `#rrggbb` color in the compact scan, which the detour through
  `compact_slow_path` still adds to (a hex token still costs more than a plain one).

### Fixes and Problems: a function call for every space between two tokens

- **Problem.** The first CI run on the real `msx` and `mid-engine` files (run 13; compact scan 2.4 to
  3.2 times the full scanner, compact plus `to_tokens` 0.96 to 1.22 times) left the compact scan of
  `msx_all` at about 160 instructions per token. callgrind by function: `tokenize_compact` 2.61M of
  5.19M instructions and `skip_whitespace` 1.04M (20 percent), for 32,447 tokens.
- **Cause.** By line, half of `skip_whitespace` is the answer for one space before a token (the
  function's entry and exit, `bytes.get`, the two table lookups, the stores: about 16 instructions a
  call, at about 33,800 calls), and about a third is the loop over a line break and its indent (about
  100 instructions at each of the 3,221 line breaks). The function is not inlined into the compact
  loop, so every token behind a space paid for a call. A first guess, that the loop over the indent
  was the cost, was wrong.
- **Fix.** `skip_whitespace` is now the two early answers, `#[inline(always)]`, followed by a call to
  `skip_whitespace_run` (`#[inline(never)]`), which is the old loop unchanged. No other code moved.
- **Measured.** Wall-clock, release with LTO off, `fast-lexer`, one shared 1-vCPU machine, best
  median of three alternating runs, microseconds, before and after, for the compact scan: `msx_all`
  310.8 and 285.1, `msx_aurora_emblem` 30.8 and 27.5, `msx_anim_motion_path` 34.4 and 31.0,
  `msx_mid_qr_k` 2.3 and 2.1, `mxui_all` 15.1 and 14.9; `small_10kb` 13.8 and 13.1, `medium_100kb`
  127.7 and 119.4, `large_1mb` 1,330 and 1,258, `elements_database` 644.0 and 628.5, `string_heavy`
  86.7 and 82.0, `comment_heavy` 80.7 and 79.5, `quickfuncs_heavy` 75.2 and 70.0,
  `whitespace_heavy` 50.9 and 49.4, `hex_heavy` 150.0 and 140.0: faster on all fourteen inputs, by 1.3
  to 10.7 percent (the real files by 1.3 to 10.7, most by 8 to 10). The full scanner is faster on
  thirteen of fourteen (2 to 8.6 percent; `large_1mb` +0.4) and compact plus `to_tokens` on thirteen
  of fourteen (0.6 to 4.7 percent; `mxui_all` +0.6). Instructions before and after: compact
  `msx_all` 5,187,553 and 4,740,288 (-8.6 percent), `elements_database` -3.9, `whitespace_heavy`
  -4.8, `small_10kb` -2.6; full scanner `msx_all` 10,808,979 and 10,105,872 (-6.5), `elements_database`
  -7.2, `whitespace_heavy` -3.6, `small_10kb` -2.4. The code-moving control of the radix entry (same
  instruction counts, -3.1 to +3.6 percent) is the noise this has to beat; it does on every input.
- **Tried and not kept.** Taking a run of only spaces and newlines eight bytes at a time (a `u64` xor
  with a word of spaces) in front of the loop: with the word built from eight indexed bytes the
  instruction count went up on every input (+4.5 percent compact `msx_all`, +32 on `whitespace_heavy`);
  with one 8-byte load and the newline tested first it came down to -1.4 percent on `msx_all`, -0.6 on
  `elements_database` and +4.5 on `whitespace_heavy` (whose runs have tabs and `\r`, which send the run
  back to the old loop after the work was done). Typical indents are shorter than eight bytes, so the
  loop is not the cost. Left out.
- **How it was checked.** The oracles through both scanners equal the recorded hashes (`tokhash` 4,290
  lines and `tokexh 4 300000` 14 lines, no difference, `skip_whitespace` being shared). The whole
  suite with `fast-lexer`: 53 targets, 1,197 passed, 0 failed, 9 ignored, and 33 doctests; without
  it 1,196 passed. Lib warnings 118, rustdoc warnings 32, as before. Eleven guarded mutants of the
  whitespace code (the two early answers, the fallthrough, the run handler's newline count, last
  newline and column, the scalar limit, the guard on column 0): nine caught (eight by the oracles, one
  that takes the first newline of a long run and not the last by `lexer_fast_paths`), two that give
  the same output (a smaller scalar limit, which the vector path answers the same, and the guard on
  column 0, which cannot fire).
- **On CI.** Run 14 of `lexer-throughput.yml` (commit 5fdce1b), against run 13, which had the same
  CPU model on its arm64 leg (Neoverse-V3), so the two can be compared directly, with `logos` as the
  control: `logos` (spans) is at 1.000 of its run 13 speed (median of the nine bench inputs). The
  compact scan is 13.5 percent faster (9.9 to 16.1 percent on every input; 8.6 to 18.3 percent on the
  five files in `benches/fixtures/lexer/`), the full scanner 6.0 percent and compact plus `to_tokens`
  4.1 percent. Compact over `logos` (spans) on that leg went from 0.68 to 0.91 to 0.76 to 1.01. This
  is more than the sandbox gave (a median of about 5 percent), so Arm gains more from losing the call
  than x86 does. The x64 leg of run 14 was another CPU than in run 13 and is not compared.
- **Not measured.** Whether a longer front part (the line break and an indent shorter than 8 bytes)
  pays.

### Fixes and Problems: identifiers were scanned a byte at a time

- **Problem.** Compact against `logos` (spans) was 0.7 to 0.9 on most inputs of run 13, and the
  benchmark's `logos` baseline is not the fastest `logos` can go: its loop calls `black_box` on every
  token and span, which `logos` keeping a kind and a span per token in a `Vec` (12 bytes, no line or
  column) does not pay (that variant is faster than the spans one on eight of the nine bench inputs,
  not on every file of one kind below). With the timer changed to time the way criterion does (the
  result dropped inside the timed region), the sandbox reproduces the CI ratios of the x64 legs
  (compact over `logos` spans 0.72 to 1.80), and compact over that stored `logos` is 0.65 to 0.93 on
  eight of the nine inputs (`string_heavy` 1.83): `logos` is 1.07 to 1.54 times as fast, of which line
  and column tracking is 7 to 10 percent (the tracking study). A file of one kind of token per file
  shows where it comes from; ns per token, compact before this change, `logos` (spans), `logos` kept
  in a `Vec`:

  | Kind | compact | logos spans | logos stored |
  |---|---:|---:|---:|
  | identifier (3 to 10 letters) | 18.6 | 15.3 | 16.4 |
  | keyword | 23.7 | 24.9 | 27.1 |
  | symbol | 5.2 | 7.8 | 8.3 |
  | integer | 9.6 | 8.8 | 8.8 |
  | decimal | 11.7 | 11.3 | 11.7 |
  | string, no escape | 10.0 | 22.2 | 22.1 |
  | `//` comment | 17.4 | 21.3 | 21.7 |
  | two-character operator | 19.4 | 14.8 | 15.8 |
  | `#rrggbb` | 14.0 | 8.6 | 6.9 |
  | date | 17.5 | 7.9 | 6.1 |

  Symbols are 53 to 55 percent of the tokens of `msx_all` and `mxui_all` and identifiers 22 to 28 percent,
  operators about 1 percent, so the identifier is the kind that matters; the operator, color and date
  gaps are real and rare (colors and dates take the detour through `compact_slow_path`).
- **What `logos` does.** `logos` 0.15 has no architecture-specific or SIMD code, so its speed on Arm
  is its speed on x64: portable code. The root of its lexer is a 256-entry table that feeds a jump
  table, and every state that loops on itself (identifier bytes, whitespace, a comment body) is a
  `_fast_loop!`: one bounds check per 16 bytes, then a chain of 16 table tests that returns at the
  first byte that fails, with no loop counter and no per-byte bounds check.
- **Fix.** `ident_run` (above): the same chain, eight bytes at a time, in the identifier arm. Nothing
  else changed; the full scanner does not use it.
- **Measured.** Wall-clock, release with LTO off, `fast-lexer`, one shared 1-vCPU machine, best
  median of three alternating runs, microseconds, before and after, for the compact scan: the file of
  identifiers 559.4 and 521.0 (-6.9 percent), `small_10kb` 13.1 and 11.7, `medium_100kb` 120.4 and
  107.5, `large_1mb` 1,239 and 1,128, `elements_database` 619.8 and 534.0, `string_heavy` 80.5 and
  81.0, `comment_heavy` 78.8 and 72.5, `quickfuncs_heavy` 69.3 and 63.8, `whitespace_heavy` 49.0 and
  42.4, `hex_heavy` 137.7 and 128.2, `msx_all` 284.6 and 265.4, `msx_aurora_emblem` 27.3 and 25.0,
  `msx_anim_motion_path` 30.8 and 27.6, `msx_mid_qr_k` 2.2 and 2.0, `mxui_all` 15.1 and 13.0: faster
  on thirteen of fourteen, by 6.7 to 13.9 percent (`string_heavy` +0.6, which has next to no
  identifiers). Compact plus `to_tokens` is faster on thirteen of fourteen (1.9 to 7.2 percent;
  `string_heavy` +1.8). The full scanner does not change (within 2.6 percent, and the same
  instruction count). Instructions, compact, before and after: the file of identifiers 5,404,219 and
  4,700,740 (-13.0 percent), `elements_database` 8,544,772 and 7,805,401 (-8.7), `whitespace_heavy`
  1,497,443 and 1,440,897 (-3.8), `msx_all` 4,741,402 and 4,624,431 (-2.5), `small_10kb` 688,716
  and 679,659 (-1.3); the full scanner within 0.01 percent on all five.
- **Tried and not kept.** A word-at-a-time scan with arithmetic: 8 bytes loaded as a `u64`, the
  bytes that are `[A-Za-z0-9_]` found with range tests that cannot carry into the next byte, the end of
  the word with `trailing_zeros`, which has no branch that depends on how long the word is. It was
  the hypothesis that the end of a variable-length loop costs a mispredicted branch per identifier.
  The instruction count went up (compact `msx_all` +2.8 percent, the file of identifiers +0.5) and
  wall-clock was mixed: -0.4 to -5.3 percent on the generated inputs, -1.8 on `msx_all`, but +4.0 on
  `msx_aurora_emblem`, +7.1 on `msx_anim_motion_path`, +10.7 on the file of identifiers and +8.8 on
  the file of keywords. About twenty operations for eight bytes cost more than they save for words of
  six letters. The chain of table tests, which does less work per byte and leaves at the byte that
  fails, is what paid.
- **How it was checked.** The oracles through both scanners equal the recorded hashes (`tokhash`
  4,290 lines, `tokexh 4 300000` 14 lines, no difference). The three new unit tests pass. The whole
  suite with `fast-lexer`: 53 targets, 1,200 passed, 0 failed, 9 ignored, and 33 doctests; without
  it 1,199 passed. Lib warnings 118, rustdoc warnings 32, as before. Fourteen guarded mutants (the
  eight exits of the chain, the chunk step, the tail loop, the expression-context rule, the end of
  input after a `-`, a digit after a `-`, the bytes skipped after a `-`): twelve caught, two that give
  the same output (a chunk step of 7, which tests a byte again that is known to be one, and skipping
  the letter after a `-`, which the next run would include).
- **On CI.** Run 15 is the first with this change, and its CPUs are not the ones of run 14, so the
  effect of this change alone cannot be separated. Against run 12, on the two CPU models that are in
  both runs, the radix, whitespace and identifier changes together: the compact scan is 22 percent
  faster on arm64 Neoverse-N2 (median of the nine inputs; 9 to 67 percent) and 20 percent on x64 EPYC
  9V45 (13 to 56 percent), with `logos` (spans) at 1.00 and 1.04 of its run 12 speed. Compact over
  `logos` (spans) on N2 went from 0.41 to 0.90 to 0.68 to 0.96, on the EPYC from 0.52 to 1.19 to 0.76
  to 1.30.
- **Not measured.** Whether a 16-byte chain (`logos`' width) beats the 8-byte one.
  The same chain for the digit runs of integers and decimals (compact is at 0.9 to 1.0 of `logos` on
  those), which are shared with the full scanner. The `logos` baseline of the benchmark with a
  `Vec` of spans (it would show the 1.07 to 1.54 times gap above on CI).

### Fixes and Problems: the benchmark's warm allocator and its `logos` baseline flatter the compact scan

- **Problem.** In run 15 the Windows legs are far below the Linux ones on the larger inputs (compact
  over `logos` (spans): `large_1mb` 0.56 and 0.70 against 0.79 and 1.00, `elements_database` 0.61 and
  0.81 against 0.96 and 1.30), and an earlier reading of the benchmark showed that `logos` (spans)
  keeps nothing while the compact scan stores 20 bytes for every token.
- **Cause, measured.** The benchmark calls the same function thousands of times, so the allocator
  hands the same freed memory back each time and the pages of the token `Vec` are already mapped. A
  process that compiles one file does not get that, and Windows (and macOS) give large blocks back to
  the system, so every run of a benchmark there pays the page faults too. On Linux this can be forced
  with `MALLOC_MMAP_THRESHOLD_=65536 MALLOC_TRIM_THRESHOLD_=65536 MALLOC_TOP_PAD_=0`. Compact over
  `logos` (spans), criterion-style timing, best median of three, default allocator and forced:
  `large_1mb` 0.82 and 0.56 (compact 1,273 and 1,858 microseconds, `logos` 1,038 and 1,044),
  `elements_database` 0.97 and 0.68, `medium_100kb` 0.85 and 0.61: the Windows values, from an
  allocator setting and nothing else. In the same cold condition, microseconds, warm and cold:

  | Input | compact | compact + `to_tokens` | full scanner |
  |---|---:|---:|---:|
  | `msx_all` | 294.3 and 445.9 | 737.5 and 1,298.7 | 836.6 and 1,371.6 |
  | `elements_database` | 574.7 and 861.0 | 1,423.4 and 2,631.7 | 1,637.5 and 2,846.1 |
  | `large_1mb` | 1,147.5 and 1,667.6 | 2,974.2 and 5,131.2 | 3,553.3 and 5,422.3 |

  Cold is 1.45 to 1.52 times warm for the compact scan, 1.73 to 1.85 for compact plus `to_tokens` and
  1.53 to 1.74 for the full scanner; the page faults of `msx_all` are 152 microseconds for the 20 byte
  tokens of the compact scan (34 percent of its cold time) and 535 for the 72 byte tokens of the full
  scanner (39 percent). Cold, compact plus `to_tokens` is 1.06 to 1.08 times as fast as the full
  scanner (1.13 to 1.19 warm). The slower Windows heap is the likely reason the full scanner is also
  worse, next to `logos` (owned text), on `string_heavy` and `quickfuncs_heavy` (not tested here).
- **What was done.** The `logos (stored)` column (`stored_tokens`): `logos` keeping a kind and a span
  per token in a `Vec`, which is the work compact does apart from line and column. Nothing in the
  lexer changed. The capacity the compact scan reserves for its tokens (`input.len() / 6`, which is
  short for dense code: `quickfuncs_heavy` has 2.7 bytes per token) was tried at a quarter, a third
  and a half of the input length: within 3 percent in all eight cases, 6 percent in the best (cold),
  so it was left alone.
- **What it means.** A one-shot compile pays the cold numbers, and for it the cost of lexing is mostly
  memory: the tokens of the 197 KB `msx_all` are 2.3 MB as rich tokens and 0.65 MB as compact ones,
  and writing them to pages the process has not touched is more than a third of the time of either
  scanner. Making the scan itself faster has little left to give (on the x64 leg of run 15 compact is
  at or above `logos` (spans) on six of the nine inputs, and the cold numbers are the allocator's). What would give
  it is not building the vector: a parser that reads the compact tokens a section or a line at a
  time out of a buffer of a few thousand tokens that stays in the cache and is reused, or at least
  reads the 20 byte tokens and not the 72 byte ones.
- **Not done.** That consumer (it is the compile pipeline, the parser pass). A cold mode for the
  benchmark on the Linux legs (the three `MALLOC_` variables in the workflow; the macOS and Windows legs
  are cold already). Shrinking `RawToken` from 20 to 16 bytes. A faster allocator for the command-line
  tools on Windows (malloc and free are 36 percent of a compile, and the Windows heap is the slower
  one).

### Fixes and Problems: nothing could reach the compact route's testing mode

- **Problem.** The bug-injection campaigns of the `to_tokens` and radix changes each left one mutant
  alive in the result `to_tokens` builds: `drop_sc`, an empty `static_calls` handed on instead of the
  full scanner's, and (caught only through the oracle's metadata) the same for
  `prefixed_constructors`. No test compared the two lists between the compact route and the full
  scanner.
- **Cause.** `tokenize_compact` gives the testing analysis to the full scanner
  (`DebugConfig::is_testing`), and `is_testing` is `cfg!(test)`: true only while the library's own
  unit tests run. A file under `tests/` links the library built without it, and I found no other way to
  set it, so `static_calls`, which only the testing analysis fills in, is empty for every input of
  every integration test and every oracle.
- **Fix.** A unit test in `lexer.rs` (`compact_testing_mode_tests`). Its source has two static calls
  (`Enum.getValues`, `Math.sqrt`) and a prefixed constructor; it checks first that the full scanner's
  lists are not empty (so that the test cannot pass for lack of anything to compare), then that the
  compact route's tokens are the full scanner's and that its `static_calls`, `prefixed_constructors`
  and `metadata` are equal by their `Debug` text. Test-only code; nothing else changed.
- **Checked.** The lib unit suite: 571 passed (570 and this one), 0 failed. Two guarded mutants of the
  result `to_tokens` builds (`static_calls`, and `prefixed_constructors`, replaced by an empty list)
  both fail the test, and the control run passes.
- **Not looked at.** The other reason for the fallback, a language version that gates tokens
  (`!version_allows_all_tokens`), which takes the same `from_result` route.

### SIMD identifier scan behind `simd-lexer` (2026-12-22)

Run lengths first: whitespace runs of 16 bytes or more are at most about 1 percent of runs, so the whitespace SIMD almost never runs, while identifiers are mostly 4 to 15 bytes. Comments and strings already use `memchr`.

Measured on an x86_64 VM (Rust 1.97, LTO off, prototypes of the compact scan):

- One 16 byte load per identifier, real compact scan: 7 percent faster on the repository's own `.mdix` files concatenated (936 KB), 2 to 7 percent faster on msx_all, elements_database, small_10kb, medium_100kb, large_1mb, quickfuncs_heavy and random names, 10 percent slower on mxui_all (a small file lexed repeatedly, where the branch predictor learns the scalar loop). Kept behind the feature.
- A bare lexer written to compare techniques (identical tokens): per identifier SIMD was 17 percent faster on the repository files and 32 percent faster on random names, and slower on small repeated inputs. Use inputs that are not repetitive when judging branchy against SIMD code.
- Block walk as in Validark's Zig tokenizer and simd-lexing (classify 64 bytes once, jump with trailing zeros), in the same bare lexer: 1.6 times slower with SSE2 compares and 1.5 times slower with AVX2 `vpshufb` classification (geometric mean). Each position depends on the previous mask, which the branchy loop avoids. Do not retry it token by token. Validark's full design emits all tokens of a block at once and relies on comments and strings ending at a newline, padded input and 2 byte tokens without line or column; none of that holds here.
- 64 byte bitmask designs bolted onto the compact scan (sliding window, whole-file first pass): 9 and 27 percent slower. Not kept.
- The oxc style chunk loop left to the compiler to vectorise: 1.7 times slower. Not kept.
- WASM (node 22): `-C target-feature=+simd128` alone was 5 percent faster on the geometric mean (up to 21 percent) through `memchr`; hand written loops added nothing. That is a build flag, not this feature.
- AArch64 (CI A/B run of 2026-12-23, ubuntu-24.04-arm): 2 to 13 percent slower on every input, so the NEON scan was removed. x64 (ubuntu-latest) was 1 to 9 percent faster on most inputs and 3 to 6 percent slower on quickfuncs_heavy, msx_mid_qr_k and mxui_all. macos-latest was too noisy to judge.

### Token classes against logos, and scalar fast paths (2026-12-23)

Time over logos (stored) for one random input per token class, x86_64 VM, Rust 1.97, LTO off (1.00 is level), before and after: date 3.1 to 1.4, timestamp 3.15 to 1.36, float `2.5f` 1.9 to 1.1, hex color 1.9 to 1.5, arithmetic sign 1.26 to 0.98, symbol 1.11 to 1.02. Unchanged and still behind: hex int 1.7, binary int 1.35, two character operators 1.33, indented lines 1.24, keywords 1.23. Integers and doubles measured 1.0 to 1.15 here, on files of mostly 6 digit numbers; with random lengths they are far faster than logos (next entry). Identifiers, comments and strings were already ahead.

Changes:

- Numbers with a suffix, dates, radix literals and colors go from the token loop straight to their scanners, not through the general slow path. The call is outside `scan_compact`, because calling from inside it was tried before and slowed other input.
- `YYYY-MM-DD` and `YYYY-MM-DDTHH:MM:SSZ` are checked at fixed places.
- A float's `f` suffix ends the number in the first scan.
- A symbol whose next byte cannot make an operator skips the operator lookups (`OP_SECOND`, kept in step by a test).
- Plain digit runs are read eight bytes at a time. Without it the repository files, msx_all and elements_database were 4 to 7 percent slower. Date fields keep the byte loop: the eight byte read made timestamps 40 percent slower.
- A new line and indentation fast path in `skip_whitespace` changed nothing and was dropped.

Whole compact scan, time after over before: msx_all, large_1mb, elements_database and medium_100kb 0.91, hex_heavy and the concatenated repository files 0.94, other inputs 0.92 to 1.00. These changes are safe Rust and apply to every target.

### First CI gap run, and radix and color literals (2026-12-24)

The first "Lexer gap to logos" run did not compare anything: both trees shared one target directory, Cargo took the second tree as already built, and "before" and "after" both ran the old code. Only the `after+simd` column (x64) was the new code. The workflow now builds each tree separately, alternates rounds and prints each tree's commit.

ubuntu-latest, new code with `simd-lexer`, time over logos: elements_database 0.67, string_heavy 0.76, large_1mb 0.91, medium_100kb 0.94, small_10kb 0.95, comment_heavy 1.00, whitespace_heavy 1.07, quickfuncs_heavy 1.12, hex_heavy 1.23. With random digit lengths integers and doubles are at 0.44 and 0.51: the eight byte digit read, which the local class files did not show. The two identical builds also measured each runner's noise: about 1 percent on ubuntu-24.04-arm (7 at worst), 8 on ubuntu-latest, 20 on the Windows runners and 30 on macos-latest. Arm numbers for the new code are still to come.

`0x` and `0b` literals go from the token loop straight to `scan_compact_radix`, which finds its digits with an unrolled table run, and `#RRGGBB` is one fixed check. Local, time over logos: hex color 1.58 to 1.23, hex int 1.69 to 1.53, binary int 1.37 to 1.33, hex_heavy 1.42 to 1.31, everything else unchanged.

Forcing Linux to return freed memory to the OS (the `MALLOC_` variables) moved the ratios only a few percent, so memory is not the main reason the Windows runners trail on whole files. The cause is not known.

### Newline and indentation fast path, and what each change does (2026-12-26)

`skip_whitespace` takes line breaks and the indentation after them inline (`\n` or `\r\n`, then spaces and tabs with the unrolled `table_run`, blank lines included) and hands only a lone `\r` on to `skip_whitespace_run`. Tokens are unchanged, and `lexer_compact.rs` checks every line and column against the definition.

CI "Lexer newline path" #1, time with the path over without: ubuntu-latest 0.90 to 0.98 on every input, windows-latest 0.94 to 0.98 (one 2 microsecond input 1.08), ubuntu-24.04-arm and windows-11-arm mostly 0.96 to 1.01, with whitespace_heavy at 1.05 and 1.06. The full scanner, which shares the function, stayed within noise. The guess that Windows pays more for the call was wrong: x64 Linux gained most. On the x86 VM used for local work the real files did not move, so the local numbers alone would have rejected it.

CI "Lexer ablation" #1 (ubuntu-24.04-arm), time with one change removed over the current code, above 1.00 meaning the change helps: eight byte digit read 1.58 (integers), 1.60 (doubles), 1.33 (floats), 0.96 to 1.01 on whole inputs; direct literal route 1.70 (dates), 1.30 (hex colors), 1.11 (hex_heavy); `f` suffix 1.61 (floats), 0.93 (integers); symbol shortcut 1.08 (symbols), 0.94 (operators), 1.01 to 1.03 on whole inputs. All kept.

GitHub gives a runner different hardware from run to run, and ratios against logos move by 10 to 20 percent with it, so compare numbers only within one run.

### The parser reads compact tokens (2026-12-27)

The loader and the imports resolver tokenize with `tokenize_compact`, split `@CONFIG` and extract sections on the compact entries, and build each full `Token` once, into its section's `Vec`. Before, one 72 byte token list for the whole file went through a comment filter and was then copied into growing section lists.

Equivalence: 1,195 inputs (the repository's `.mdix` files and the fuzz set, 960 of them valid UTF-8) gave the same `@CONFIG` tokens, parsed document and parse errors on both paths, checked with a temporary probe. Whole compiles were not used for this: on old and new code alike, some files give different output from run to run (current timestamps, and values that follow `HashMap` order).

On `mdix_files/chemistry_db/elements_database.mdix` with its imports (x86_64 VM, Rust 1.97, LTO off): `compile_to_document` median 30.4 to 28.0 ms warm and 33.5 to 29.7 ms with freed memory returned to the OS (the `MALLOC_` variables); bytes allocated 63.2 to 51.0 MB, allocation count and peak about unchanged. Using `tokenize_compact().to_tokens()` alone gained under 2 percent, within noise.


### The parser does less formatting and copying (2026-12-29)

Four changes, none of which alters output.

- **Sections build into the document's arena.** `parse_section_inner` takes the arena to build in. Sections parsed in order get the document's own, so nothing is appended afterwards; parallel ones get an arena each, appended in source order (the first is moved, not copied). A section that yields nothing is truncated away.
- **`IdentifierPatternAnalyzer` formats only what it writes.** Its debug messages were built before the logger decided to drop them. `classify_data_pattern` returns names borrowed from the tokens, and `analyze_data_pattern` wraps it.
- **Blank tokens are tested without a string.** `Token::has_blank_value` answers what `get_token_value().trim().is_empty()` did.
- **Names are borrowed or joined directly.** The data parser borrows identifiers from the tokens instead of copying them, and joins `namespace.function` with `concat`.

Equivalence, old build against new. Parser output and errors matched on the full and compact token paths for 1,834 inputs: `.mdix` files under 30,000 characters and 900 mutated copies of them, about half with `error_handling -> "continue"`. Whole compiles were then compared for the repository's 1,224 `.mdix` files and the benchmark inputs at their real paths, so imports resolve. The raw `Document` debug text is not stable between runs of one build (value resolution fills the arena in `HashMap` order, and some files call `Guid` functions), so files that differed were compared again with arena ids, offsets and the text blob normalised, and the last 12 on the lines that stay fixed across six runs. All matched.

The `fast-lexer` tests and doctests pass on Rust 1.75 (1,243 passed, 35 ignored), and the default features type-check.

On x86_64 (one-core VM, Rust 1.97, LTO off, `fast-lexer`): parser-only time fell 29 to 37 percent on `elements_database`, `FullDataTestWithFunc`, `FullFunctionTest` and `ComplexFull`, and parser instructions 37 to 48 percent (counted inside `parse_document`, which leaves out building tokens from the compact entries; with that included, the three files rechecked were 34 to 41 percent lower). A generated file of tables and group arrays with no calls gained 6 percent in time and 7 in instructions. A generated file of 400 quickfunctions and 400 calls (110 KB) parsed in half the time and instructions. On those five files whole-compile instructions fell 6 to 13 percent; whole-compile wall clock was too noisy on this VM to state more than a few percent. Not measured: ARM, Windows, macOS, builds without `fast-lexer`.

### Six section parsers read compact tokens (2027-01-01)

`@DLM`, `@ENUMS`, `@IMPORTS`, `@SCHEMA`, `@RAW` and `@SECURITY` now read compact entries directly, with no `Token` built. `@QUICKFUNCS` and `@DATA` are next.

Equivalence, old build against new: 1,834 inputs (repository files under 30,000 characters and mutated copies) gave the same parser output and errors on the full and compact token paths, and whole compiles matched on them and on the 889 repository and benchmark files that use these sections, once values that differ between two runs of one build were allowed for. Tests pass on Rust 1.75 (1,245 with doctests, 35 ignored).

On x86_64 (one-core VM, Rust 1.97, LTO off, `fast-lexer`), parser-only time: a generated enums file 20 percent lower, a generated imports file 4 percent lower, data-heavy files unchanged within noise. Not measured: `@SCHEMA`, `@RAW`, `@SECURITY` and `@DLM` files, ARM, Windows, macOS.

Found while checking, and unchanged by this work:
- `should_terminate_parsing` is true while the shared `ErrorManager` holds any error and the strategy is `halt`. A caller of the public `Tokenizer::new` or `GeneralParser::new` that does not call `clear_errors` between files can get fewer error reports for the next file. `DixLoader` clears its own manager for each load.
- On 146 broken inputs the full and compact paths differed when both ran in one process on the shared manager. With a manager of their own, 145 matched. The last matches on its own and differs only inside the batch; the cause is not traced.

### A `)` missing at the end of `@DATA` no longer panics a debug build (2027-01-01)

Both function call parsers in `data_section_parser.rs` lowered `current_function_call_depth` twice when the `)` was missing and the strategy was not `halt`, which underflowed. A release build wrapped, after the section had ended, so its output was not affected.
