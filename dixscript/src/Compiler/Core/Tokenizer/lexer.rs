// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "lexer.rs"
// ============================================================================
//! DixScript Lexer — tokenises a `.mdix` source buffer into a `Vec<Token>`.
//!
//! `Tokenizer`'s input is `&[u8]`. `new`/`new_with_error_manager` (the
//! `&str`-taking versions) are thin wrappers over `_from_bytes` cores, kept
//! for every existing caller that only ever has text. `@RAW` content-block
//! payloads (see `scan_raw_content_block`) are recorded as byte offsets and
//! never pass through UTF-8 validation; every other token still does, via
//! `Tokenizer::slice_at` (which, for input that came in as `&str`, only checks that a span starts
//! and ends on a char boundary).
//!
//! ## Numeric literal additions (v1.0.0)
//!
//! ### Underscore separators
//! Any integer, hex, or binary literal may contain `_` between digits as a
//! visual separator. Underscores are stripped before parsing:
//!   `1_000_000`  → `Integer(1000000)`
//!   `0xFF_FF`    → `Integer(65535)`
//!   `0b1111_0000` → `Integer(240)`
//! Underscores inside date/timestamp literals are intentionally NOT supported.
//!
//! ### Binary literals  (`0b` / `0B`)
//! Prefix `0b` or `0B` followed by `0` / `1` digits (with optional `_`).
//! Fits in i32 → `Integer`. Overflows i32 → `Long`. `L` suffix → `Long`.
//!   `0b1010`          → `Integer(10)`
//!   `0b1111_0000`     → `Integer(240)`
//!   `0b1L`            → `Long(1)`
//!
//! ### Long (64-bit) integers  (`L` / `l` suffix)
//! Appending `L` or `l` to any integer literal (decimal, hex, binary) emits
//! `Long(i64)` instead of `Integer(i32)`.
//!   `9_000_000_000L`  → `Long(9000000000)`
//!   `0xDEAD_BEEFL`    → `Long(3735928559)`
//!   `0b1111L`         → `Long(15)`
//! Plain integers that overflow i32 are also auto-promoted to `Long`:
//!   `3_000_000_000`   → `Long(3000000000)`

use memchr::memchr;
use super::token::{Token, TokenType, SectionId};
use super::compact::{CompactTokens, RawKind, RawToken};
use super::token_text::TokenText;
use super::char_tables::{ALPHA_UNDERSCORE, DIGIT, HEX_DIGIT, IDENT_CONT, IDENT_START, WHITESPACE};
use super::platform;
use crate::ErrorManager::{ErrorManager, LexicalErrorType, DebugConfig};
use crate::Compiler::Core::Config::OperationalSettings;
use crate::Compiler::VersionControl::VersionManager;

const INITIAL_TOKEN_POOL_SIZE: usize = 256;
const MAX_RECOVERY_ATTEMPTS:   usize = 10;
/// Whitespace runs up to this long are scanned byte by byte; see `skip_whitespace`.
const SCALAR_WHITESPACE_RUN:   usize = 16;

/// The reserved words, by length first and then by text.
///
/// This replaced a `phf::Map`. `phf` hashes every key with SipHash-1-3 before it looks
/// anything up, which was about 7 percent of the lexer for a lookup that almost always
/// ends in "not a keyword". Here a word whose length matches no keyword is rejected on the
/// length alone, and the rest compare against at most a dozen short constants.
#[inline]
pub(super) fn keyword_token(identifier: &str) -> Option<TokenType> {
    match identifier.len() {
        2 => match identifier {
            "if" => Some(TokenType::Keyword("if")),
            "or" => Some(TokenType::Keyword("or")),
            _ => None,
        },
        3 => match identifier {
            "and" => Some(TokenType::Keyword("and")),
            "not" => Some(TokenType::Keyword("not")),
            "int" => Some(TokenType::Keyword("int")),
            "hex" => Some(TokenType::Keyword("hex")),
            "chk" => Some(TokenType::Keyword("chk")),
            "let" => Some(TokenType::Keyword("let")),
            "mut" => Some(TokenType::Keyword("mut")),
            "any" => Some(TokenType::Keyword("any")),
            _ => None,
        },
        4 => match identifier {
            "true" => Some(TokenType::Bool(true)),
            "null" => Some(TokenType::Keyword("null")),
            "else" => Some(TokenType::Keyword("else")),
            "elif" => Some(TokenType::Keyword("elif")),
            "then" => Some(TokenType::Keyword("then")),
            "enum" => Some(TokenType::Keyword("enum")),
            "date" => Some(TokenType::Keyword("date")),
            "bool" => Some(TokenType::Keyword("bool")),
            "blob" => Some(TokenType::Keyword("blob")),
            "miss" => Some(TokenType::Keyword("miss")),
            "from" => Some(TokenType::Keyword("from")),
            "long" => Some(TokenType::Keyword("long")),
            _ => None,
        },
        5 => match identifier {
            "false" => Some(TokenType::Bool(false)),
            "float" => Some(TokenType::Keyword("float")),
            "tuple" => Some(TokenType::Keyword("tuple")),
            "regex" => Some(TokenType::Keyword("regex")),
            "array" => Some(TokenType::Keyword("array")),
            "const" => Some(TokenType::Keyword("const")),
            _ => None,
        },
        6 => match identifier {
            "string" => Some(TokenType::Keyword("string")),
            "double" => Some(TokenType::Keyword("double")),
            "object" => Some(TokenType::Keyword("object")),
            "return" => Some(TokenType::Keyword("return")),
            "global" => Some(TokenType::Keyword("global")),
            "verify" => Some(TokenType::Keyword("verify")),
            _ => None,
        },
        9 => match identifier {
            "timestamp" => Some(TokenType::Keyword("timestamp")),
            _ => None,
        },
        10 => match identifier {
            "from_cloud" => Some(TokenType::Keyword("from_cloud")),
            _ => None,
        },
        _ => None,
    }
}

/// What the compact scanner records for a word: the same answer as [`keyword_token`] (`None` is
/// [`RawKind::Identifier`], `Bool(true)` and `Bool(false)` have kinds of their own, every other
/// reserved word is [`RawKind::Keyword`]) without building a `TokenType` or validating UTF-8.
/// `compact_keyword_kind_agrees_with_keyword_token` pins the two together.
#[inline(always)]
fn keyword_kind(word: &[u8]) -> RawKind {
    match word.len() {
        2 => match word {
            b"if" | b"or" => RawKind::Keyword,
            _ => RawKind::Identifier,
        },
        3 => match word {
            b"and" | b"not" | b"int" | b"hex" | b"chk" | b"let" | b"mut" | b"any" => RawKind::Keyword,
            _ => RawKind::Identifier,
        },
        4 => match word {
            b"true" => RawKind::BoolTrue,
            b"null" | b"else" | b"elif" | b"then" | b"enum" | b"date" | b"bool" | b"blob"
            | b"miss" | b"from" | b"long" => RawKind::Keyword,
            _ => RawKind::Identifier,
        },
        5 => match word {
            b"false" => RawKind::BoolFalse,
            b"float" | b"tuple" | b"regex" | b"array" | b"const" => RawKind::Keyword,
            _ => RawKind::Identifier,
        },
        6 => match word {
            b"string" | b"double" | b"object" | b"return" | b"global" | b"verify" => RawKind::Keyword,
            _ => RawKind::Identifier,
        },
        9 => if word == b"timestamp" { RawKind::Keyword } else { RawKind::Identifier },
        10 => if word == b"from_cloud" { RawKind::Keyword } else { RawKind::Identifier },
        _ => RawKind::Identifier,
    }
}

// ── First-byte classes ───────────────────────────────────────────────────────

/// `[A-Za-z_]`: identifier, keyword or prefixed constructor.
const START_IDENT:  u8 = 1;
/// `1`-`9`: a decimal literal. (`0` can start `0x` and `0b`, so it takes the full chain.)
const START_DIGIT:  u8 = 2;
/// A byte that starts no multi-character construct: it is always a one-character symbol (or an
/// error for a control or whitespace character).
const START_SINGLE: u8 = 3;

/// What `scan_token` does with each possible first byte. `0` means the full chain.
///
/// The bytes left on the full chain are the ones some earlier test of the chain looks at:
/// `/` (comments, `/=`), `@` (sections), the three quotes, `$` (interpolation), `0` (hex and binary
/// prefixes), `-` (negative numbers, `->`), `#` (colors), the first byte of every two and three
/// character operator (`= : * % & + ! < > | ~ ^`) and `{` (an `@RAW` content block).
static START_CLASS: [u8; 256] = {
    let mut t = [START_SINGLE; 256];
    let mut i = 0usize;
    while i < 256 {
        let b = i as u8;
        if (b >= b'A' && b <= b'Z') || (b >= b'a' && b <= b'z') || b == b'_' { t[i] = START_IDENT; }
        else if b >= b'1' && b <= b'9' { t[i] = START_DIGIT; }
        i += 1;
    }
    let chain = b"/@\"'`$0-#=:*%&+!<>|~^{";
    let mut j = 0usize;
    while j < chain.len() { t[chain[j] as usize] = 0; j += 1; }
    t
};

// ── Operators ─────────────────────────────────────────────────────────────────

/// Bytes that can be the second byte of a two or three character operator.  A symbol
/// followed by anything else needs no operator lookup.  A test keeps this in step with
/// `operator_type2` and `operator_type3`.
static OP_SECOND: [bool; 256] = {
    let mut table = [false; 256];
    let set = b"%&*+-:<=>?|_";
    let mut i = 0;
    while i < set.len() {
        table[set[i] as usize] = true;
        i += 1;
    }
    table
};

/// The three character operators. Shared by the full scanner and the compact one.
#[inline(always)]
fn operator_type3(c: u8, n: u8, t: u8) -> Option<TokenType> {
    match (c, n, t) {
        (b'*', b'*', b'=') => Some(TokenType::ArithmeticAssignOp("**=")),
        (b'<', b'<', b'=') => Some(TokenType::BitwiseOp("<<=")),
        (b'>', b'>', b'=') => Some(TokenType::BitwiseOp(">>=")),
        (b'>', b'_', b'<') => Some(TokenType::BitwiseOp(">_<")),
        _ => None,
    }
}

/// The two character operators. Shared by the full scanner and the compact one.
#[inline(always)]
fn operator_type2(c: u8, n: u8) -> Option<TokenType> {
    match (c, n) {
        (b'=', b'>') => Some(TokenType::Arrow),
        (b':', b':') => Some(TokenType::DoubleColon),
        (b'-', b'>') => Some(TokenType::SwitchCase),
        (b'*', b'*') => Some(TokenType::ArithmeticOp("**")),
        (b'%', b'%') => Some(TokenType::ArithmeticOp("%%")),
        (b'%', b'&') => Some(TokenType::ArithmeticOp("%&")),
        (b'&', b'%') => Some(TokenType::ArithmeticOp("&%")),
        (b'+', b'+') => Some(TokenType::ArithmeticOp("++")),
        (b'-', b'-') => Some(TokenType::ArithmeticOp("--")),
        (b'+', b'=') => Some(TokenType::ArithmeticAssignOp("+=")),
        (b'-', b'=') => Some(TokenType::ArithmeticAssignOp("-=")),
        (b'*', b'=') => Some(TokenType::ArithmeticAssignOp("*=")),
        (b'/', b'=') => Some(TokenType::ArithmeticAssignOp("/=")),
        (b'%', b'=') => Some(TokenType::ArithmeticAssignOp("%=")),
        (b'=', b'=') => Some(TokenType::ComparisonOp("==")),
        (b'!', b'=') => Some(TokenType::ComparisonOp("!=")),
        (b'<', b'=') => Some(TokenType::ComparisonOp("<=")),
        (b'>', b'=') => Some(TokenType::ComparisonOp(">=")),
        (b'&', b'&') => Some(TokenType::LogicalOp("&&")),
        (b'|', b'|') => Some(TokenType::LogicalOp("||")),
        (b'<', b'<') => Some(TokenType::BitwiseOp("<<")),
        (b'>', b'>') => Some(TokenType::BitwiseOp(">>")),
        (b'~', b'?') => Some(TokenType::BitwiseOp("~?")),
        (b'&', b'=') => Some(TokenType::BitwiseOp("&=")),
        (b'|', b'=') => Some(TokenType::BitwiseOp("|=")),
        (b'^', b'=') => Some(TokenType::BitwiseOp("^=")),
        _ => None,
    }
}

/// The operator spelled by `text` (two or three bytes), for the compact stream's converter.
pub(super) fn operator_type(text: &[u8]) -> Option<TokenType> {
    match text {
        [c, n, t] => operator_type3(*c, *n, *t),
        [c, n]    => operator_type2(*c, *n),
        _ => None,
    }
}

// ── Plain decimals ───────────────────────────────────────────────────────────

/// `10^0` to `10^22`: every one of these is exactly representable as an `f64`.
const POW10: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11,
    1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

/// The `simd-lexer` form of `ident_run`: 16 bytes at a time, on targets whose ABI
/// guarantees the instructions.
#[cfg(all(feature = "simd-lexer", target_arch = "x86_64"))]
#[inline(always)]
fn ident_run(bytes: &[u8], from: usize) -> usize {
    super::platform::find_ident_end(bytes, from) - from
}

/// Digits, then any number of a single `_` between two digits and more digits: `(end, has `_`)`,
/// `None` when there is no digit at `p`. The plain case is one loop and one comparison. A free
/// function with `#[inline(always)]` because a closure here was compiled as a call of its own.
/// The length of the run of `[A-Za-z0-9_]` bytes at `from`, as `logos` does it: one bounds check
/// for eight bytes, then a chain of table tests that leaves at the first byte that is not one.
#[cfg(not(all(feature = "simd-lexer", target_arch = "x86_64")))]
#[inline(always)]
fn ident_run(bytes: &[u8], from: usize) -> usize {
    let mut pos = from;
    while let Some(c) = bytes.get(pos..pos + 8) {
        if IDENT_CONT[c[0] as usize] { if IDENT_CONT[c[1] as usize] { if IDENT_CONT[c[2] as usize] {
        if IDENT_CONT[c[3] as usize] { if IDENT_CONT[c[4] as usize] { if IDENT_CONT[c[5] as usize] {
        if IDENT_CONT[c[6] as usize] { if IDENT_CONT[c[7] as usize] {
            pos += 8;
            continue;
        } return pos + 7 - from; } return pos + 6 - from; } return pos + 5 - from; }
        return pos + 4 - from; } return pos + 3 - from; } return pos + 2 - from; }
        return pos + 1 - from; } return pos - from;
    }
    while pos < bytes.len() && IDENT_CONT[bytes[pos] as usize] { pos += 1; }
    pos - from
}

#[inline(always)]
fn digit_run(bytes: &[u8], mut p: usize) -> Option<(usize, bool)> {
    let len  = bytes.len();
    let from = p;
    p = digits_end(bytes, p);
    if p == from { return None; }
    let mut underscore = false;
    while p + 1 < len && bytes[p] == b'_' && DIGIT[bytes[p + 1] as usize] {
        underscore = true;
        p += 1;
        while p < len && DIGIT[bytes[p] as usize] { p += 1; }
    }
    Some((p, underscore))
}

/// The end of the digits at `p`, `None` when there is none.
#[inline(always)]
fn digits_from(bytes: &[u8], mut p: usize) -> Option<usize> {
    let from = p;
    while p < bytes.len() && DIGIT[bytes[p] as usize] { p += 1; }
    if p > from { Some(p) } else { None }
}

/// Remembers that the section `name` was met, once: `create_metadata_compact` lists them, in this
/// order, so it does not have to look at every token for them. The list is a local of
/// `tokenize_compact` and not a field of `Tokenizer`: one more field moved the full scanner's own
/// loop by 0.5 percent of its instructions.
/// The end of the run of ASCII digits at `p`, eight bytes at a time.
///
/// Used for plain numbers only: the two digit fields of a date are faster byte by byte,
/// so `digits_from` does not call this.
#[inline(always)]
fn digits_end(bytes: &[u8], mut p: usize) -> usize {
    while let Some(chunk) = bytes.get(p..p + 8) {
        let mut word = [0u8; 8];
        word.copy_from_slice(chunk);
        let x = u64::from_le_bytes(word) ^ 0x3030_3030_3030_3030;
        // Sets the high bit of every byte that is not a digit.  A carry can only leave such
        // a byte, so it never marks a digit below the first of them.
        let other = (x.wrapping_add(0x7676_7676_7676_7676) | x) & 0x8080_8080_8080_8080;
        if other != 0 {
            return p + (other.trailing_zeros() / 8) as usize;
        }
        p += 8;
    }
    while p < bytes.len() && DIGIT[bytes[p] as usize] {
        p += 1;
    }
    p
}

/// Bytes that continue a hex literal, and a binary one (`_` separates digits in both).
static HEX_RUN: [bool; 256] = radix_table(true);
static BIN_RUN: [bool; 256] = radix_table(false);

/// Bytes that indent a line.
static INDENT_RUN: [bool; 256] = {
    let mut table = [false; 256];
    table[b' ' as usize] = true;
    table[b'\t' as usize] = true;
    table
};

const fn radix_table(hex: bool) -> [bool; 256] {
    let mut table = [false; 256];
    let mut i = 0;
    while i < 256 {
        let b = i as u8;
        table[i] = b == b'_' || if hex { b.is_ascii_hexdigit() } else { b == b'0' || b == b'1' };
        i += 1;
    }
    table
}

/// Length of the run of `table` bytes at `from`, unrolled like `ident_run`.
#[inline(always)]
fn table_run(table: &[bool; 256], bytes: &[u8], from: usize) -> usize {
    let mut pos = from;
    while let Some(c) = bytes.get(pos..pos + 8) {
        let at = |i: usize| table[c[i] as usize];
        if at(0) {
            if at(1) {
                if at(2) {
                    if at(3) {
                        if at(4) {
                            if at(5) {
                                if at(6) {
                                    if at(7) {
                                        pos += 8;
                                        continue;
                                    }
                                    return pos + 7 - from;
                                }
                                return pos + 6 - from;
                            }
                            return pos + 5 - from;
                        }
                        return pos + 4 - from;
                    }
                    return pos + 3 - from;
                }
                return pos + 2 - from;
            }
            return pos + 1 - from;
        }
        return pos - from;
    }
    while pos < bytes.len() && table[bytes[pos] as usize] {
        pos += 1;
    }
    pos - from
}

fn log_section(seen: &mut Vec<String>, name: &str) {
    if !seen.iter().any(|s| s == name) { seen.push(name.to_string()); }
}

/// Parses `[-]digits.digits` to the same `f64` that `str::parse::<f64>` returns, or `None` when
/// that cannot be done with a single floating point operation.
///
/// When the digits (read as one integer) are at most 2^53 and there are at most 22 digits after
/// the dot, both the integer and the power of ten are exact `f64` values, and an IEEE division is
/// correctly rounded, so `digits / 10^fraction` is the correctly rounded value of the decimal
/// text. That is the result `str::parse` computes, reached without its general algorithm. Anything
/// else (an exponent, a longer mantissa) returns `None` and takes the standard parser.
#[inline]
pub(super) fn parse_plain_decimal(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    let (negative, digits) = match bytes.first()? {
        b'-' => (true, &bytes[1..]),
        _    => (false, bytes),
    };
    let mut mantissa: u64 = 0;
    let mut fraction_digits: usize = 0;
    let mut digit_count: usize = 0;
    let mut seen_dot = false;
    for &b in digits {
        if b == b'.' {
            if seen_dot { return None; }
            seen_dot = true;
            continue;
        }
        if !b.is_ascii_digit() { return None; }
        digit_count += 1;
        if digit_count > 19 { return None; }
        mantissa = mantissa * 10 + (b - b'0') as u64;
        if seen_dot { fraction_digits += 1; }
    }
    if digit_count == 0 || mantissa > (1u64 << 53) { return None; }
    // At most 19 digits were read, so the index is always in range; `get` keeps it checked.
    let value = mantissa as f64 / *POW10.get(fraction_digits)?;
    Some(if negative { -value } else { value })
}

// ── Tokenizer state ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy)]
struct TokenizerState {
    position:     usize,
    line:         usize,
    column:       usize,
    input_length: usize,
}

impl TokenizerState {
    #[inline] fn new(input_length: usize) -> Self {
        TokenizerState { position: 0, line: 1, column: 1, input_length }
    }
    #[inline] fn is_at_end(&self) -> bool { self.position >= self.input_length }
    #[inline] fn peek(&self, input: &[u8]) -> char {
        if self.is_at_end() { '\0' } else { input[self.position] as char }
    }
    #[inline] fn peek_next(&self, input: &[u8]) -> char {
        if self.position + 1 >= self.input_length { '\0' }
        else { input[self.position + 1] as char }
    }
    #[inline] fn peek_at(&self, input: &[u8], offset: usize) -> char {
        let pos = self.position + offset;
        if pos >= self.input_length { '\0' } else { input[pos] as char }
    }
    #[inline] fn advance(&mut self, input: &[u8]) -> char {
        if self.is_at_end() { return '\0'; }
        let current = input[self.position] as char;
        self.position += 1;
        if current == '\n' { self.line += 1; self.column = 1; } else { self.column += 1; }
        current
    }
}

// ── Tokenizer struct ──────────────────────────────────────────────────────────

pub struct Tokenizer<'src> {
    input:    &'src [u8],
    /// The same buffer as `input` when the tokenizer was built from `&str`, so it is known to be
    /// valid UTF-8 as a whole. Text spans are then cut with two char-boundary checks instead of
    /// being validated byte by byte again.
    text:     Option<&'src str>,
    settings: &'src OperationalSettings,

    version_allows_all_tokens: bool,
    debug_config:  DebugConfig,
    error_manager: ErrorManager,
    current_section: SectionId,

    prefixed_constructors_found: Vec<PrefixedConstructorInfo>,
    static_calls_found:          Vec<StaticCallInfo>,
    token_pool:                  Vec<Token>,
    /// Compact mode only (see `tokenize_compact`): the tokens emitted so far.
    raw_pool:                    Vec<RawToken>,
    estimated_tokens:            usize,
}

impl<'src> Tokenizer<'src> {
    /// Core constructor. `input` is not required to be valid UTF-8 as a
    /// whole — only the spans that actually become `Identifier`/`String`/
    /// `Comment`/etc. tokens get validated (via `Tokenizer::slice_at`),
    /// and `@RAW` content-block payloads never do at all.
    pub fn new_with_error_manager_from_bytes(
        input:         &'src [u8],
        settings:      &'src OperationalSettings,
        error_manager: ErrorManager,
    ) -> Self {
        Self::build(input, None, settings, error_manager)
    }

    fn build(
        input:         &'src [u8],
        text:          Option<&'src str>,
        settings:      &'src OperationalSettings,
        error_manager: ErrorManager,
    ) -> Self {
        // About one token per 7 bytes on the corpus; sizing for it avoids the one regrow (and the copy
        // of a few MB of tokens) that a 1-in-10 estimate paid on a large file.
        let estimated_tokens = (input.len() / 6).max(INITIAL_TOKEN_POOL_SIZE);
        let debug_config     = DebugConfig::from_debug_mode(error_manager.get_debug_mode());

        let version_allows_all_tokens = VersionManager::instance()
            .read()
            .map(|vm| {
                let v = vm.current_version();
                v.starts_with("1.") || v.starts_with("2.")
            })
            .unwrap_or(true);

        Tokenizer {
            input,
            text,
            settings,
            version_allows_all_tokens,
            debug_config,
            error_manager,
            current_section: SectionId::None,
            prefixed_constructors_found: Vec::new(),
            static_calls_found:          Vec::new(),
            token_pool:                  Vec::new(),
            raw_pool:                    Vec::new(),
            estimated_tokens,
        }
    }

    pub fn new_from_bytes(input: &'src [u8], settings: &'src OperationalSettings) -> Self {
        Self::new_with_error_manager_from_bytes(input, settings, ErrorManager::get_shared_instance())
    }

    /// Convenience wrapper for text-only source. `str::as_bytes()` is a
    /// free, zero-cost view (no copy) — every existing caller that only
    /// ever has a `&str` keeps working exactly as before, with no changes
    /// needed on their end.
    pub fn new_with_error_manager(
        input:         &'src str,
        settings:      &'src OperationalSettings,
        error_manager: ErrorManager,
    ) -> Self {
        Self::build(input.as_bytes(), Some(input), settings, error_manager)
    }

    pub fn new(input: &'src str, settings: &'src OperationalSettings) -> Self {
        Self::new_with_error_manager(input, settings, ErrorManager::get_shared_instance())
    }

    pub fn tokenize(mut self) -> TokenizationResult {
        self.token_pool.reserve_exact(self.estimated_tokens);
        let input_len = self.input.len();
        let mut state = TokenizerState::new(input_len);
        let mut recovery_attempts   = 0usize;
        let mut last_error_position = usize::MAX;

        loop {
            self.skip_whitespace(&mut state);
            if state.is_at_end() { break; }

            match self.scan_token(&mut state) {
                Ok(Some(token)) => {
                    recovery_attempts = 0;
                    if !self.version_allows_all_tokens
                        && !self.is_token_supported_slow(&token)
                    {
                        self.handle_unsupported_token(&token);
                        if self.should_terminate() { break; }
                        continue;
                    }
                    self.update_section_context(&token);
                    self.token_pool.push(token);
                }
                Ok(None) => {}
                Err(err_msg) => {
                    self.handle_tokenization_error(
                        &err_msg, &mut state,
                        &mut recovery_attempts, &mut last_error_position,
                    );
                    if self.should_terminate() { break; }
                    if self.supports_recovery() {
                        if recovery_attempts >= MAX_RECOVERY_ATTEMPTS {
                            self.error_manager.add_lexical_error(
                                LexicalErrorType::InvalidCharacter,
                                "Maximum recovery attempts exceeded — aborting tokenization".to_string(),
                                state.line, state.column, None, None,
                            );
                            break;
                        }
                        if !self.attempt_recovery(&mut state) { break; }
                        continue;
                    }
                    if self.should_continue() {
                        let error_token = Token::new(
                            TokenType::Error(err_msg.clone()),
                            state.line, state.column, self.current_section,
                        );
                        self.token_pool.push(error_token);
                        if !self.skip_to_next_valid_token(&mut state) { break; }
                    }
                }
            }
        }

        self.token_pool.push(Token::eof(state.line, state.column));

        if self.debug_config.is_testing {
            self.analyze_token_sequences();
        }

        let metadata = self.create_metadata();

        TokenizationResult {
            tokens:                self.token_pool,
            metadata,
            prefixed_constructors: self.prefixed_constructors_found,
            static_calls:          self.static_calls_found,
        }
    }

    #[inline(always)]
    fn skip_whitespace(&self, state: &mut TokenizerState) {
        let bytes = self.input;
        let start = state.position;

        // Most calls find no whitespace at all, or one space before the next token: answer those
        // before any of the setup below.
        match bytes.get(start) {
            None => return,
            Some(&first) if !WHITESPACE[first as usize] => return,
            // Line breaks and the indentation after them, the commonest gap in a file: one
            // unrolled scan per line, with no newline test on each byte.
            Some(&first) if first == b'\n' || (first == b'\r' && bytes.get(start + 1) == Some(&b'\n')) => {
                let mut newline = if first == b'\n' { start } else { start + 1 };
                let mut lines = 1;
                loop {
                    let end = newline + 1 + table_run(&INDENT_RUN, bytes, newline + 1);
                    match bytes.get(end) {
                        Some(&b'\n') => newline = end,
                        Some(&b'\r') if bytes.get(end + 1) == Some(&b'\n') => newline = end + 1,
                        // A lone `\r`: the general run takes the whole gap.
                        Some(&b) if WHITESPACE[b as usize] => break,
                        _ => {
                            state.position = end;
                            state.line    += lines;
                            state.column   = end - newline;
                            return;
                        }
                    }
                    lines += 1;
                }
            }
            Some(&b' ') => match bytes.get(start + 1) {
                Some(&next) if !WHITESPACE[next as usize] => {
                    state.position = start + 1;
                    state.column  += 1;
                    return;
                }
                None => {
                    state.position = start + 1;
                    state.column  += 1;
                    return;
                }
                _ => {}
            },
            _ => {}
        }
        self.skip_whitespace_run(state);
    }

    /// The rest of `skip_whitespace`: a run of more than one whitespace byte, or one that is not a
    /// single space. Not inlined, so that the two answers above cost no call.
    #[inline(never)]
    fn skip_whitespace_run(&self, state: &mut TokenizerState) {
        let bytes = self.input;
        let start = state.position;

        // Whitespace in a config file is short: one space, or a newline and an indent. A plain
        // loop over the first bytes beats setting up a vector load; a run that is still going
        // after SCALAR_WHITESPACE_RUN bytes is finished by the vector path below.
        let scalar_end  = bytes.len().min(start + SCALAR_WHITESPACE_RUN);
        let mut end     = start;
        let mut newline_count = 0usize;
        let mut last_newline  = 0usize;
        while end < scalar_end {
            let b = bytes[end];
            if !WHITESPACE[b as usize] { break; }
            if b == b'\n' { newline_count += 1; last_newline = end; }
            end += 1;
        }
        if end == start { return; }

        if end == scalar_end && end < bytes.len() && WHITESPACE[bytes[end] as usize] {
            let long_end = platform::find_whitespace_end(bytes, end);
            let rest     = &bytes[end..long_end];
            let rest_newlines = memchr::memchr_iter(b'\n', rest).count();
            if rest_newlines > 0 {
                newline_count += rest_newlines;
                last_newline   = end + memchr::memchr_iter(b'\n', rest).next_back().unwrap();
            }
            end = long_end;
        }

        if newline_count == 0 {
            state.column += end - start;
        } else {
            state.line  += newline_count;
            state.column = end - last_newline;
        }

        state.position = end;
        if state.column == 0 { state.column = 1; }
    }

    #[inline]
    fn handle_tokenization_error(
        &self, err_msg: &str, state: &mut TokenizerState,
        recovery_attempts: &mut usize, last_error_position: &mut usize,
    ) {
        if state.position == *last_error_position {
            *recovery_attempts += 1;
        } else {
            *recovery_attempts   = 1;
            *last_error_position = state.position;
        }
        self.error_manager.add_lexical_error(
            LexicalErrorType::InvalidCharacter, err_msg.to_string(),
            state.line, state.column, None, None,
        );
    }

    fn handle_unsupported_token(&self, token: &Token) {
        let msg = if self.debug_config.is_enabled {
            let v = VersionManager::instance().read()
                .map(|vm| vm.current_version().to_string())
                .unwrap_or_else(|_| "unknown".to_string());
            format!("Token type not supported in version {}", v)
        } else {
            "Token type not supported in current version".to_string()
        };
        self.error_manager.add_lexical_error(
            LexicalErrorType::InvalidCharacter, msg,
            token.line, token.column, None, None,
        );
    }

    fn attempt_recovery(&self, state: &mut TokenizerState) -> bool {
        let start_position = state.position;
        while !state.is_at_end() && state.position < start_position + 100 {
            let current = state.peek(self.input);
            if current.is_whitespace() { self.skip_whitespace(state); return true; }
            if matches!(current, ';' | ',' | '}' | ')' | ']') {
                state.advance(self.input); return true;
            }
            if current.is_alphanumeric() || matches!(current, '"' | '\'' | '`' | '@') { return true; }
            state.advance(self.input);
        }
        !state.is_at_end()
    }

    fn skip_to_next_valid_token(&self, state: &mut TokenizerState) -> bool {
        while !state.is_at_end() {
            let current = state.peek(self.input);
            if current.is_whitespace() { self.skip_whitespace(state); return true; }
            if current.is_alphanumeric()
                || matches!(current, '"' | '\'' | '`' | '@' | '{' | '[') { return true; }
            state.advance(self.input);
        }
        false
    }

    /// `length` bytes of the input from `start`, as text; `""` when they are not valid UTF-8.
    ///
    /// Real UTF-8 validation lives here, and only here: every token that carries text
    /// (identifiers, string literals, comments, numeric raw slices) goes through this. It falls
    /// back to `""` on invalid UTF-8 rather than panicking, as it did when the lexer took
    /// `&[u8]` input only. When the whole input is known to be valid (built from `&str`), a span
    /// is valid exactly when both of its ends sit on char boundaries, so that is all it checks.
    #[inline]
    fn slice_at(&self, start: usize, length: usize) -> &'src str {
        let end = (start + length).min(self.input.len());
        match self.text {
            Some(text) => text.get(start..end).unwrap_or(""),
            None       => std::str::from_utf8(&self.input[start..end]).unwrap_or(""),
        }
    }

    #[inline] fn should_terminate(&self) -> bool { self.error_manager.should_terminate_parsing() }
    #[inline] fn supports_recovery(&self) -> bool { !self.should_terminate() || self.should_continue() }
    #[inline] fn should_continue(&self) -> bool { self.error_manager.has_errors() && !self.should_terminate() }

    #[inline]
    fn is_token_supported_slow(&self, token: &Token) -> bool {
        VersionManager::instance().read()
            .map(|vm| vm.is_token_valid_for_version(&token.token_type))
            .unwrap_or(true)
    }

    #[inline(always)]
    fn is_hex_digit(&self, c: char) -> bool {
        (c as u32) < 256 && HEX_DIGIT[c as usize]
    }

    /// Moves `current_section` when `token` opens a section. Only the nine section tokens (and
    /// a `Keyword`, whose payload `get_section_context` inspects) can; every other token returns
    /// after one discriminant test instead of calling `get_section_context` and comparing strings.
    #[inline]
    fn update_section_context(&mut self, token: &Token) {
        let section = match &token.token_type {
            TokenType::SectionConfig     => SectionId::Config,
            TokenType::SectionDLM        => SectionId::Dlm,
            TokenType::SectionEnums      => SectionId::Enums,
            TokenType::SectionImports    => SectionId::Imports,
            TokenType::SectionQuickFuncs => SectionId::QuickFuncs,
            TokenType::SectionData       => SectionId::Data,
            TokenType::SectionSecurity   => SectionId::Security,
            TokenType::SectionRaw        => SectionId::Raw,
            TokenType::SectionSchema     => SectionId::Schema,
            TokenType::Keyword(_) => match token.token_type.get_section_context() {
                Some(ctx) => SectionId::from_context_str(ctx),
                None      => return,
            },
            _ => return,
        };
        self.current_section = section;
    }

    #[inline]
    fn is_advanced_section(&self) -> bool {
        matches!(self.current_section, SectionId::QuickFuncs | SectionId::Imports | SectionId::Dlm)
    }

    /// Returns true if `bytes[pos]` is an identifier continuation character.
    /// Used by suffix checks to avoid consuming a letter that starts a following identifier.
    #[inline]
    fn is_ident_cont_at(&self, pos: usize) -> bool {
        if pos >= self.input.len() { return false; }
        let b = self.input[pos];
        (b as u32) < 256 && IDENT_CONT[b as usize]
    }

    /// True when the last two tokens pushed were `content` `->` — the exact
    /// and only trigger for treating the next `{` as the start of an `@RAW`
    /// content block instead of a plain brace. `meta_data -> {` and
    /// `using -> {` in the same `@RAW(...)` section are unaffected, since
    /// their preceding identifier is `meta_data`/`using`, not `content`.
    #[inline]
    fn just_saw_content_arrow(&self) -> bool {
        let raw = self.raw_pool.len();
        if raw != 0 {
            // Compact mode: the last two tokens are in `raw_pool`; one of them may have come from
            // the full scanner (it is then the finished `Token` in `rich_pool`, see `tokenize_compact`).
            return raw >= 2
                && self.raw_pool[raw - 1].kind == RawKind::Operator
                && &self.input[self.raw_pool[raw - 1].start as usize..self.raw_pool[raw - 1].end as usize] == b"->"
                && self.raw_pool[raw - 2].kind == RawKind::Identifier
                && &self.input[self.raw_pool[raw - 2].start as usize..self.raw_pool[raw - 2].end as usize] == b"content";
        }
        let n = self.token_pool.len();
        n >= 2
            && matches!(self.token_pool[n - 1].token_type, TokenType::SwitchCase)
            && matches!(&self.token_pool[n - 2].token_type, TokenType::Identifier(id) if id == "content")
    }
}

// ── Token scanning ────────────────────────────────────────────────────────────

impl<'src> Tokenizer<'src> {
    /// The full scanner's entry point for the compact scanner's fallback. A separate, never-inlined
    /// function so that `scan_token` keeps a single inlinable caller (`tokenize`): with two callers
    /// the compiler stopped inlining it into `tokenize` and the full scanner got slower.
    #[inline(never)]
    fn scan_token_fallback(&mut self, state: &mut TokenizerState) -> Result<Option<Token>, String> {
        self.scan_token(state)
    }

    #[inline(always)]
    fn scan_token(&mut self, state: &mut TokenizerState) -> Result<Option<Token>, String> {
        if state.is_at_end() { return Ok(None); }

        // First-byte dispatch. Most tokens are identifiers, numbers and plain punctuation, and for
        // those the chain below only ever ends in one place, so they go there directly. Every
        // other first byte still walks the chain in its original order. Which bytes may skip the
        // chain is decided by `START_CLASS`.
        match START_CLASS[self.input[state.position] as usize] {
            START_IDENT => {
                // Letters and `_` start an identifier, a keyword or a `b:(` / `t:(` / `r:(`
                // constructor, and nothing earlier in the chain applies to them.
                let b = self.input[state.position];
                if matches!(b, b'b' | b't' | b'r')
                    && self.input.get(state.position + 1) == Some(&b':')
                    && self.input.get(state.position + 2) == Some(&b'(')
                {
                    return Ok(Some(self.scan_prefixed_constructor(state)));
                }
                return Ok(Some(self.scan_identifier_or_keyword(state)));
            }
            START_DIGIT  => return self.scan_numeric_literal(state),
            START_SINGLE => {
                // Printable ASCII on this class is always `Symbol(c)`: the characters that
                // `scan_single_character` gives another type (`+ - * / % ^ & |` and `< > = !`) are
                // all on the full chain. Control bytes, whitespace bytes and bytes above 0x7F
                // still go through it, with its error handling.
                let b = self.input[state.position];
                if b > 0x20 && b < 0x7F {
                    let (line, column) = (state.line, state.column);
                    state.position += 1;
                    state.column   += 1;
                    return Ok(Some(Token::new(
                        TokenType::Symbol(b as char), line, column, self.current_section,
                    )));
                }
                return self.scan_single_character(state);
            }
            _ => {}
        }

        let current = state.peek(self.input);

        // Comments
        if current == '/' {
            let next = state.peek_next(self.input);
            if next == '/' { return Ok(Some(self.scan_single_line_comment(state))); }
            if next == '*' { return self.scan_multi_line_comment(state); }
        }

        // Section keywords
        if current == '@' {
            if let Some(t) = self.try_scan_section_keyword(state) { return Ok(Some(t)); }
        }

        // String literals
        if current == '"' || current == '\'' {
            return self.scan_string_literal(state);
        }

        // Raw / verbatim strings — `...`. May contain literal newlines and
        // embedded quote characters; no escape processing at all. Emits the
        // same TokenType::String(content) as "..." so every existing parser,
        // LSP feature, and the compactor already handle it correctly with no
        // further changes — the delimiter is purely a lexer-level concern.
        if current == '`' {
            return self.scan_raw_string(state);
        }

        // Interpolated strings
        if current == '$' && self.is_advanced_section() {
            let next = state.peek_next(self.input);
            if next == '"' || next == '\'' {
                return self.scan_interpolated_string(state);
            }
        }

        // Prefixed numeric literals: 0x (hex) and 0b (binary)
        if current == '0' {
            let next = state.peek_next(self.input);
            if next == 'x' || next == 'X' { return self.scan_hex_literal(state); }
            if next == 'b' || next == 'B' { return self.scan_binary_literal(state); }
        }

        // Numeric literals (decimal, float, double, date, timestamp)
        if current.is_ascii_digit()
            || (current == '-' && state.peek_next(self.input).is_ascii_digit())
        {
            return self.scan_numeric_literal(state);
        }

        // Hex colors
        if current == '#' { return Ok(Some(self.scan_hex_color(state))); }

        // Multi-char operators
        if let Some(t) = self.try_scan_multi_char_operator(state) { return Ok(Some(t)); }

        // Prefixed constructors (b:(…), t:(…), r:(…))
        //
        // Must require the '(' immediately after the colon. Without it, a
        // single-letter identifier named "b", "t", or "r" followed by "::"
        // (a GroupArray/table-path separator, e.g. `b.child::`) or by a lone
        // ':' (a TableProperty separator, e.g. `b: 5`) gets swallowed as the
        // start of a constructor literal: the colon is consumed as the
        // constructor's marker, leaving the second ':' of "::" (or nothing,
        // for a single ':') stray in the stream and desyncing the parser.
        // The real constructor grammar is always `<letter>:(...)` with the
        // paren directly after the colon, so checking for it here is a safe,
        // fully-disambiguating condition — it can never reject genuine
        // constructor usage while correctly falling through to identifier
        // scanning for `b::`/`b:`/`t::`/`r::` etc.
        if current.is_ascii_alphabetic()
            && state.peek_next(self.input) == ':'
            && state.peek_at(self.input, 2) == '('
            && self.is_valid_prefixed_constructor(state)
        {
            return Ok(Some(self.scan_prefixed_constructor(state)));
        }

        // Identifiers / keywords
        if (current as u32) < 256 && IDENT_START[current as usize] {
            return Ok(Some(self.scan_identifier_or_keyword(state)));
        }

        // @RAW content block: `content -> {`, then `---tag` on its own line, the
        // payload bytes, `---tag` on its own line, then `}` (bare tags — no trailing dashes).
        // Only triggered inside @RAW, and only right after `content ->` —
        // every other `{` (including `meta_data -> {` / `using -> {` in the
        // same section) falls through to scan_single_character as normal.
        if current == '{' && self.current_section == SectionId::Raw && self.just_saw_content_arrow() {
            return self.scan_raw_content_block(state);
        }

        self.scan_single_character(state)
    }

    fn scan_single_line_comment(&self, state: &mut TokenizerState) -> Token {
        let start_column = state.column;
        let start_line   = state.line;
        state.advance(self.input);
        state.advance(self.input);
        let comment_start = state.position;
        let bytes = self.input;
        if let Some(offset) = memchr(b'\n', &bytes[state.position..]) {
            let content = TokenText::new(self.slice_at(comment_start, offset));
            state.position += offset + 1;
            state.line += 1;
            state.column = 1;
            return Token::new(TokenType::Comment(content), start_line, start_column, self.current_section);
        }
        let content = TokenText::new(self.slice_at(comment_start, bytes.len() - comment_start));
        state.position = bytes.len();
        Token::new(TokenType::Comment(content), start_line, start_column, self.current_section)
    }

    fn scan_multi_line_comment(&self, state: &mut TokenizerState) -> Result<Option<Token>, String> {
        let start_column = state.column;
        let start_line   = state.line;
        state.advance(self.input);
        state.advance(self.input);
        let comment_start = state.position;
        let bytes = self.input;

        if let Some(offset) = memchr::memmem::find(&bytes[state.position..], b"*/") {
            let end_abs       = state.position + offset;
            let comment_bytes = &bytes[comment_start..end_abs];
            let newline_count = memchr::memchr_iter(b'\n', comment_bytes).count();
            let content       = TokenText::new(self.slice_at(comment_start, end_abs - comment_start));

            if newline_count > 0 {
                state.line += newline_count;
                let last_nl = memchr::memchr_iter(b'\n', comment_bytes).next_back().unwrap_or(0);
                state.column = (end_abs - (comment_start + last_nl)) + 2;
            } else {
                state.column += (end_abs - comment_start) + 2;
            }
            state.position = end_abs + 2;

            return Ok(Some(Token::new(
                TokenType::Comment(content), start_line, start_column, self.current_section,
            )));
        }

        self.error_manager.add_lexical_error(
            LexicalErrorType::UnterminatedString,
            "Unterminated multi-line comment".to_string(),
            start_line, start_column, None, None,
        );
        if self.should_terminate() {
            return Err(format!("Unterminated multi-line comment at line {}, col {}", start_line, start_column));
        }
        let partial = TokenText::new(self.slice_at(comment_start, bytes.len() - comment_start));
        state.position = bytes.len();
        Ok(Some(Token::new(
            TokenType::Comment(partial), start_line, start_column, self.current_section,
        )))
    }

    /// Inlined on purpose: `scan_compact_section` is a second caller, and without the attribute the
    /// compiler stops inlining this into `scan_token`, which made the full scanner 0.5 percent more
    /// instructions (a call in its loop).
    #[inline(always)]
    fn try_scan_section_keyword(&self, state: &mut TokenizerState) -> Option<Token> {
        let start_pos    = state.position;
        let start_line   = state.line;
        let start_column = state.column;

        if state.peek(self.input) != '@' { return None; }
        state.advance(self.input);

        let section_start = state.position;
        while !state.is_at_end() {
            let b = self.input[state.position];
            if b.is_ascii_alphabetic() { state.advance(self.input); } else { break; }
        }
        let section_len = state.position - section_start;
        if section_len == 0 {
            state.position = start_pos; state.line = start_line; state.column = start_column;
            return None;
        }
        let section_name = self.slice_at(section_start, section_len);

        let token_type = match section_name.to_uppercase().as_str() {
            "CONFIG"     => Some(TokenType::SectionConfig),
            "DLM"        => Some(TokenType::SectionDLM),
            "ENUMS"      => Some(TokenType::SectionEnums),
            "IMPORTS"    => Some(TokenType::SectionImports),
            "QUICKFUNCS" => Some(TokenType::SectionQuickFuncs),
            "DATA"       => Some(TokenType::SectionData),
            "SECURITY"   => Some(TokenType::SectionSecurity),
            "RAW"        => Some(TokenType::SectionRaw),
            "SCHEMA"     => Some(TokenType::SectionSchema),
            _ => None,
        };

        if let Some(tt) = token_type {
            let own_section = tt.get_section_context()
                .map(SectionId::from_context_str)
                .unwrap_or(SectionId::None);
            Some(Token::new(tt, start_line, start_column, own_section))
        } else {
            state.position = start_pos; state.line = start_line; state.column = start_column;
            None
        }
    }

    /// Scans an `@RAW` `content -> { … }` block: an opening `---tag` line, the payload
    /// bytes, and a matching closing `---tag` line (bare tag terminated by a real newline —
    /// no trailing dashes; see others/raw_section_spec.md `ContentDelimiter`).
    ///
    /// Positioned at the `{` when called (triggered by `scan_token` seeing
    /// `content ->` immediately before it, while `current_section ==
    /// SectionId::Raw`). Finds the opening `---<tag>` delimiter, records
    /// every byte up to the matching `---<tag>` closer as a `(start, end)`
    /// range into `self.input` — never copied, never passed through
    /// `str::from_utf8` — then expects the closing `}`.
    ///
    /// Opening and closing tag must match exactly (checked here). Tag
    /// *uniqueness across the whole file* is NOT checked here — this
    /// function only ever sees one block at a time, and cross-block
    /// collision detection needs every `@RAW` block already parsed, which
    /// is semantic-analysis-time information this lexer pass doesn't have.
    fn scan_raw_content_block(&mut self, state: &mut TokenizerState) -> Result<Option<Token>, String> {
        let start_line   = state.line;
        let start_column = state.column;
        state.advance(self.input); // consume '{'

        self.skip_whitespace(state);

        if !(state.peek(self.input) == '-'
            && state.peek_next(self.input) == '-'
            && state.peek_at(self.input, 2) == '-')
        {
            self.error_manager.add_lexical_error(
                LexicalErrorType::InvalidCharacter,
                "Expected '---<tag>' opening delimiter after 'content -> {'".to_string(),
                state.line, state.column, None, None,
            );
            if self.should_terminate() {
                return Err(format!(
                    "Malformed @RAW content block at line {}, col {}", state.line, state.column
                ));
            }
            return Ok(Some(Token::new(
                TokenType::Error("Malformed @RAW content block: missing opening delimiter".to_string()),
                start_line, start_column, self.current_section,
            )));
        }
        state.advance(self.input);
        state.advance(self.input);
        state.advance(self.input); // '---'

        let tag_start = state.position;
        while !state.is_at_end() {
            let c = state.peek(self.input);
            if c == '\n' || c == '\r' { break; }
            state.advance(self.input);
        }
        let tag = self.slice_at(tag_start, state.position - tag_start).to_string();

        if tag.is_empty() {
            self.error_manager.add_lexical_error(
                LexicalErrorType::InvalidCharacter,
                "Empty @RAW content delimiter tag".to_string(),
                start_line, start_column, None, None,
            );
            if self.should_terminate() {
                return Err(format!(
                    "Empty @RAW content delimiter tag at line {}, col {}", start_line, start_column
                ));
            }
        }

        // Consume the line terminator after the opening delimiter.
        if state.peek(self.input) == '\r' { state.advance(self.input); }
        if state.peek(self.input) == '\n' { state.advance(self.input); }

        let payload_start = state.position;
        let bytes         = self.input;
        let closer        = format!("---{}", tag);
        let payload_end;

        loop {
            match memchr::memmem::find(&bytes[state.position..], b"---") {
                Some(offset) => {
                    let candidate_pos = state.position + offset;

                    // Advance state up to the candidate '---' first, so
                    // line/column tracking (and any newlines inside the
                    // payload scanned so far) stay correct regardless of
                    // which branch below is taken.
                    let scanned  = &bytes[state.position..candidate_pos];
                    let newlines = memchr::memchr_iter(b'\n', scanned).count();
                    if newlines > 0 {
                        state.line += newlines;
                        let last_nl = memchr::memchr_iter(b'\n', scanned).next_back().unwrap();
                        state.column = candidate_pos - (state.position + last_nl);
                    } else {
                        state.column += candidate_pos - state.position;
                    }
                    state.position = candidate_pos;

                    let is_match = bytes[candidate_pos..].starts_with(closer.as_bytes())
                        && matches!(
                            bytes.get(candidate_pos + closer.len()),
                            None | Some(b'\r') | Some(b'\n')
                        );

                    if is_match {
                        payload_end = candidate_pos;
                        for _ in 0..closer.len() { state.advance(self.input); }
                        break;
                    } else {
                        // Not a full match for *our* tag — either a `---`
                        // that isn't a delimiter at all, or another block's
                        // delimiter appearing inside this payload (a real
                        // problem, but detecting *that* specifically needs
                        // file-wide information this function doesn't have;
                        // semantic analysis is where cross-block tag
                        // uniqueness gets enforced). Skip past these three
                        // bytes and keep scanning for our own closer.
                        state.advance(self.input);
                        state.advance(self.input);
                        state.advance(self.input);
                    }
                }
                None => {
                    self.error_manager.add_lexical_error(
                        LexicalErrorType::UnterminatedString,
                        format!("Unterminated @RAW content block: no closing '---{}---' found", tag),
                        start_line, start_column, None, None,
                    );
                    if self.should_terminate() {
                        return Err(format!(
                            "Unterminated @RAW content block (tag '{}') starting at line {}, col {}",
                            tag, start_line, start_column
                        ));
                    }
                    state.position = bytes.len();
                    return Ok(Some(Token::new(
                        TokenType::Error(format!("Unterminated @RAW content block: '{}'", tag)),
                        start_line, start_column, self.current_section,
                    )));
                }
            }
        }

        self.skip_whitespace(state);
        if state.peek(self.input) != '}' {
            self.error_manager.add_lexical_error(
                LexicalErrorType::InvalidCharacter,
                "Expected '}' to close @RAW content block".to_string(),
                state.line, state.column, None, None,
            );
            if self.should_terminate() {
                return Err(format!(
                    "Missing '}}' after @RAW content block at line {}, col {}", state.line, state.column
                ));
            }
        } else {
            state.advance(self.input); // consume '}'
        }

        Ok(Some(Token::new(
            TokenType::RawContent { tag, start: payload_start, end: payload_end },
            start_line, start_column, self.current_section,
        )))
    }

    fn scan_string_literal(&self, state: &mut TokenizerState) -> Result<Option<Token>, String> {
        let start_line   = state.line;
        let start_column = state.column;
        let quote        = state.peek(self.input) as u8;
        state.advance(self.input);

        let bytes        = self.input;
        let search_start = state.position;
        let mut pos      = search_start;
        // Only a string with escapes needs a buffer; a plain one is copied once, from the source.
        let mut content  = String::new();
        let mut has_escapes = false;

        loop {
            let remaining = &bytes[pos..];
            if let Some(offset) = memchr::memchr3(quote, b'\\', b'\n', remaining) {
                let found_pos  = pos + offset;
                let found_char = bytes[found_pos];

                if found_char == quote {
                    let content = if !has_escapes {
                        TokenText::new(self.slice_at(search_start, found_pos - search_start))
                    } else {
                        content.push_str(self.slice_at(pos, found_pos - pos));
                        TokenText::from(content)
                    };
                    state.position = found_pos + 1;
                    state.column  += found_pos + 1 - search_start;

                    let token_type = if quote == b'\'' {
                        TokenType::StringSingle(content)
                    } else {
                        TokenType::String(content)
                    };
                    return Ok(Some(Token::new(token_type, start_line, start_column, self.current_section)));

                } else if found_char == b'\\' {
                    has_escapes = true;
                    content.push_str(self.slice_at(pos, found_pos - pos));
                    if found_pos + 1 < bytes.len() {
                        let escaped = bytes[found_pos + 1] as char;
                        content.push(self.process_escape_sequence(escaped));
                        pos = found_pos + 2;
                    } else {
                        pos = found_pos + 1;
                    }
                } else {
                    break;
                }
            } else {
                break;
            }
        }

        self.error_manager.add_lexical_error(
            LexicalErrorType::UnterminatedString,
            "Unterminated string literal".to_string(),
            start_line, start_column, None, None,
        );
        if self.should_terminate() {
            return Err(format!("Unterminated string at line {}, col {}", start_line, start_column));
        }
        let partial    = TokenText::new(self.slice_at(search_start, bytes.len() - search_start));
        state.position = bytes.len();
        let token_type = if quote == b'\'' { TokenType::StringSingle(partial) } else { TokenType::String(partial) };
        Ok(Some(Token::new(token_type, start_line, start_column, self.current_section)))
    }

    /// Raw / verbatim string: `` `...` ``.
    ///
    /// No escape processing — a backslash is a literal backslash, and both
    /// `"` and `'` may appear unescaped inside. The only terminator is the
    /// next backtick, so a literal backtick cannot appear in the content
    /// (same single-character-delimiter tradeoff `"`/`'` already have for
    /// their own quote char). Unlike `scan_string_literal`, an embedded raw
    /// newline is content, not an error — that's the entire point of this
    /// literal form.
    ///
    /// Emits `TokenType::String(content)`, the same variant `"..."` produces.
    /// Deliberately not a new token variant: every parser, the compactor, and
    /// every LSP feature already treat `TokenType::String` correctly, so
    /// reusing it means this literal form works everywhere immediately with
    /// zero downstream changes. The tradeoff is re-serialization (compactor
    /// minification): a raw string whose content contains a literal newline
    /// or an unescaped `"` will not currently round-trip correctly if
    /// minified, since `render_token` in compactor.rs naively rewraps
    /// `TokenType::String` content in `"..."` without re-escaping. Fixing
    /// that is a separate, isolated compactor.rs change — it does not block
    /// lexing, parsing, or any LSP feature, since none of them re-emit
    /// source text.
    fn scan_raw_string(&self, state: &mut TokenizerState) -> Result<Option<Token>, String> {
        let start_line   = state.line;
        let start_column = state.column;
        state.advance(self.input); // consume opening `

        let bytes         = self.input;
        let content_start = state.position;

        if let Some(offset) = memchr::memchr(b'`', &bytes[state.position..]) {
            let end_abs       = state.position + offset;
            let content_bytes = &bytes[content_start..end_abs];
            let newline_count = memchr::memchr_iter(b'\n', content_bytes).count();
            let content        = TokenText::new(self.slice_at(content_start, end_abs - content_start));

            if newline_count > 0 {
                state.line += newline_count;
                let last_nl  = memchr::memchr_iter(b'\n', content_bytes).next_back().unwrap_or(0);
                state.column = (end_abs - (content_start + last_nl)) + 1;
            } else {
                state.column += (end_abs - content_start) + 1;
            }
            state.position = end_abs + 1;

            return Ok(Some(Token::new(
                TokenType::String(content), start_line, start_column, self.current_section,
            )));
        }

        self.error_manager.add_lexical_error(
            LexicalErrorType::UnterminatedString,
            "Unterminated raw string literal".to_string(),
            start_line, start_column, None, None,
        );
        if self.should_terminate() {
            return Err(format!("Unterminated raw string at line {}, col {}", start_line, start_column));
        }
        let partial = TokenText::new(self.slice_at(content_start, bytes.len() - content_start));
        state.position = bytes.len();
        Ok(Some(Token::new(TokenType::String(partial), start_line, start_column, self.current_section)))
    }

    fn scan_interpolated_string(&self, state: &mut TokenizerState) -> Result<Option<Token>, String> {
        let start_line   = state.line;
        let start_column = state.column;
        state.advance(self.input);
        let quote       = state.advance(self.input);
        let mut content     = String::new();
        let mut brace_depth = 0i32;

        while !state.is_at_end() {
            let current = state.peek(self.input);
            if current == quote && brace_depth == 0 {
                state.advance(self.input); break;
            } else if current == '{' {
                brace_depth += 1; content.push(state.advance(self.input));
            } else if current == '}' {
                if brace_depth > 0 { brace_depth -= 1; }
                content.push(state.advance(self.input));
            } else if current == '\\' {
                state.advance(self.input);
                if !state.is_at_end() {
                    let escaped = state.advance(self.input);
                    content.push(self.process_escape_sequence(escaped));
                }
            } else {
                content.push(state.advance(self.input));
            }
        }
        if brace_depth != 0 {
            self.error_manager.add_lexical_error(
                LexicalErrorType::UnterminatedString,
                "Unmatched braces in interpolated string".to_string(),
                start_line, start_column, None, None,
            );
            if self.should_terminate() {
                return Err(format!("Unmatched braces at line {}, col {}", start_line, start_column));
            }
        }
        Ok(Some(Token::new(
            TokenType::InterpolatedString(TokenText::from(content)), start_line, start_column, self.current_section,
        )))
    }

    #[inline]
    fn process_escape_sequence(&self, escaped: char) -> char {
        escape_char(escaped)
    }
}

/// The character that the escape sequence `\c` stands for. The one table behind both scanners:
/// `scan_string_literal` and `scan_interpolated_string` use it while they scan, and
/// `CompactTokens::to_tokens` uses it to build the text of a string the compact scanner only
/// measured. An unknown escape stands for the character itself.
#[inline]
pub(super) fn escape_char(escaped: char) -> char {
    match escaped {
        'n'  => '\n', 't' => '\t', 'r' => '\r',
        '\\' => '\\', '"' => '"',  '\'' => '\'',
        '{'  => '{',  '}' => '}',  '0'  => '\0',
        _    => escaped,
    }
}

// ── Numeric scanning ──────────────────────────────────────────────────────────

impl<'src> Tokenizer<'src> {

    // ── Decimal / float / date / timestamp ───────────────────────────────────

    fn scan_numeric_literal(&self, state: &mut TokenizerState) -> Result<Option<Token>, String> {
        let start_column = state.column;
        let start_line   = state.line;
        let start_pos    = state.position;
        let bytes        = self.input;
        let len          = bytes.len();

        let mut has_dot            = false;
        let mut has_exponent       = false;
        let mut is_negative        = false;
        let mut dash_count         = 0u8;
        let mut colon_count        = 0u8;
        let mut is_date            = false;
        let mut is_timestamp       = false;
        let mut in_timezone_offset = false;
        let mut has_underscore     = false;

        // Nothing a numeric literal is made of is a newline, so the position is kept in a local
        // and the line and column are updated once, after the loop.
        let mut pos = start_pos;
        if bytes[pos] == b'-' { pos += 1; is_negative = true; }

        while pos < len {
            let b = bytes[pos];

            if DIGIT[b as usize] {
                pos += 1;
            }
            // ── Underscore separator — only in pure numeric (not date/timestamp)
            else if b == b'_' && !is_date && !is_timestamp {
                has_underscore = true;
                pos += 1;
            }
            else if b == b'.' && !has_dot && !has_exponent && !is_date {
                let next_pos = pos + 1;
                if next_pos < len && DIGIT[bytes[next_pos] as usize] {
                    has_dot = true; pos += 1;
                } else { break; }
            }
            else if (b == b'e' || b == b'E') && !has_exponent && !is_date {
                has_exponent = true;
                pos += 1;
                if pos < len {
                    let nb = bytes[pos];
                    if nb == b'+' || nb == b'-' { pos += 1; }
                }
            }
            else if b == b'-' && dash_count < 2 && !is_negative {
                dash_count += 1; is_date = true; pos += 1;
            }
            else if b == b'T' && is_date {
                is_timestamp = true; pos += 1;
            }
            else if b == b':' && is_timestamp {
                if in_timezone_offset && colon_count >= 2 { pos += 1; }
                else if colon_count < 2 { colon_count += 1; pos += 1; }
                else { break; }
            }
            else if b == b'.' && is_timestamp {
                pos += 1;
            }
            else if b == b'Z' && is_timestamp {
                pos += 1; break;
            }
            else if (b == b'+' || b == b'-') && is_timestamp {
                if bytes[start_pos..pos].contains(&b'T') {
                    in_timezone_offset = true; pos += 1;
                } else { break; }
            }
            else { break; }
        }
        state.position = pos;
        state.column  += pos - start_pos;

        // Extract the raw slice. It is copied only when underscores have to be stripped, or when
        // it becomes the text of a date or timestamp token; a plain number is parsed in place.
        let raw = self.slice_at(start_pos, pos - start_pos);
        let stripped: String;
        let number_string: &str = if has_underscore {
            stripped = raw.chars().filter(|&c| c != '_').collect();
            &stripped
        } else {
            raw
        };

        if is_timestamp {
            return Ok(Some(Token::new(
                TokenType::Timestamp(number_string.to_string()), start_line, start_column, self.current_section,
            )));
        }
        if is_date {
            return Ok(Some(Token::new(
                TokenType::Date(number_string.to_string()), start_line, start_column, self.current_section,
            )));
        }

        self.create_numeric_token(number_string, has_dot, has_exponent, state, start_line, start_column)
    }

    fn create_numeric_token(
        &self,
        number_string: &str,
        has_dot:       bool,
        has_exponent:  bool,
        state:         &mut TokenizerState,
        start_line:    usize,
        start_column:  usize,
    ) -> Result<Option<Token>, String> {
        // ── Type suffix — check before consuming anything irreversibly ─────────
        // L / l  → Long (only valid on integer literals, not float/double)
        // f / F  → Float
        // Mutually exclusive; L on a float literal is a lex error.
        //
        // LOOKAHEAD GUARD: only treat L/l as Long suffix when the character
        // immediately after it is NOT an identifier continuation character.
        // This prevents e.g. `789Level` being tokenised as Long(789) +
        // Identifier("evel"). If L/l is followed by [A-Za-z0-9_], the L is
        // the start of a following identifier and we leave it alone.
        let mut has_float_suffix = false;
        let mut has_long_suffix  = false;

        if !state.is_at_end() {
            let nb = self.input[state.position];
            match nb {
                b'L' | b'l' if !has_dot && !has_exponent => {
                    // Only consume as Long suffix if not followed by ident continuation
                    if !self.is_ident_cont_at(state.position + 1) {
                        state.advance(self.input);
                        has_long_suffix = true;
                    }
                }
                b'f' | b'F' => {
                    state.advance(self.input);
                    has_float_suffix = true;
                }
                _ => {}
            }
        }

        // ── Long suffix → parse as i64 ────────────────────────────────────────
        if has_long_suffix {
            return match number_string.parse::<i64>() {
                Ok(v)  => Ok(Some(Token::new(
                    TokenType::Long(v), start_line, start_column, self.current_section,
                ))),
                Err(_) => self.handle_invalid_number(
                    &format!("{}L", number_string), start_line, start_column,
                ),
            };
        }

        // ── Float / Double / Scientific / Integer ─────────────────────────────
        let token_type = if has_exponent {
            if has_float_suffix {
                match number_string.parse::<f32>() {
                    Ok(v)  => TokenType::Float(v),
                    Err(_) => return self.handle_invalid_number(number_string, start_line, start_column),
                }
            } else {
                match number_string.parse::<f64>() {
                    Ok(v)  => TokenType::ScientificNotation(v),
                    Err(_) => return self.handle_invalid_number(number_string, start_line, start_column),
                }
            }
        } else if has_dot {
            if has_float_suffix {
                match number_string.parse::<f32>() {
                    Ok(v)  => TokenType::Float(v),
                    Err(_) => return self.handle_invalid_number(number_string, start_line, start_column),
                }
            } else {
                match parse_plain_decimal(number_string)
                    .map(Ok)
                    .unwrap_or_else(|| number_string.parse::<f64>())
                {
                    Ok(v)  => TokenType::Double(v),
                    Err(_) => return self.handle_invalid_number(number_string, start_line, start_column),
                }
            }
        } else if has_float_suffix {
            match number_string.parse::<f32>() {
                Ok(v)  => TokenType::Float(v),
                Err(_) => return self.handle_invalid_number(number_string, start_line, start_column),
            }
        } else {
            // Plain integer — try i32 first; auto-promote to i64 on overflow
            match number_string.parse::<i32>() {
                Ok(v) => TokenType::Integer(v),
                Err(_) => match number_string.parse::<i64>() {
                    Ok(v)  => TokenType::Long(v),
                    Err(_) => return self.handle_invalid_number(number_string, start_line, start_column),
                },
            }
        };

        Ok(Some(Token::new(token_type, start_line, start_column, self.current_section)))
    }

    fn handle_invalid_number(
        &self, number_string: &str, start_line: usize, start_column: usize,
    ) -> Result<Option<Token>, String> {
        self.error_manager.add_lexical_error(
            LexicalErrorType::InvalidNumericFormat,
            format!("Invalid numeric format: {}", number_string),
            start_line, start_column, None, None,
        );
        if self.should_terminate() {
            return Err(format!("Invalid number format: {}", number_string));
        }
        Ok(Some(Token::new(
            TokenType::Error(format!("Invalid number: {}", number_string)),
            start_line, start_column, self.current_section,
        )))
    }

    // ── Hex literals: 0x … ───────────────────────────────────────────────────
    // Accepts underscore separators: 0xFF_FF_FF_FF
    // Accepts L suffix (with lookahead guard): 0xDEAD_BEEFL → Long
    // Produces Integer for i32-range values, Long for overflow or explicit L.
    // Note: there is no dedicated TokenType::HexLiteral — hex integer
    // notation is semantically an integer value, so it's emitted as
    // TokenType::Integer/Long like any other numeric literal.
    // Use #RRGGBB notation for hex color values (produces TokenType::HexColor).

    fn scan_hex_literal(&self, state: &mut TokenizerState) -> Result<Option<Token>, String> {
        let start_column = state.column;
        let start_line   = state.line;
        state.advance(self.input); // '0'
        state.advance(self.input); // 'x' / 'X'

        let hex_start = state.position;
        let bytes     = self.input;
        let mut has_underscore = false;

        while !state.is_at_end() {
            let b = bytes[state.position];
            if (b as u32) < 256 && HEX_DIGIT[b as usize] {
                state.advance(self.input);
            } else if b == b'_' {
                has_underscore = true;
                state.advance(self.input);
            } else {
                break;
            }
        }

        // Check L / l suffix with lookahead guard: only consume if not
        // followed by an identifier continuation character.
        let has_long_suffix = !state.is_at_end() && {
            let nb = bytes[state.position];
            if (nb == b'L' || nb == b'l') && !self.is_ident_cont_at(state.position + 1) {
                state.advance(self.input);
                true
            } else {
                false
            }
        };

        // Length of the hex digit run (L already consumed and excluded).
        let hex_digit_len = state.position - hex_start - if has_long_suffix { 1 } else { 0 };
        let raw = self.slice_at(hex_start, hex_digit_len);

        // Strip underscores (L/l were already excluded by the length calculation,
        // but we filter them defensively in case of any edge case).
        let hex_part: String = if has_underscore {
            raw.chars().filter(|&c| c != '_' && c != 'L' && c != 'l').collect()
        } else {
            raw.chars().filter(|&c| c != 'L' && c != 'l').collect()
        };

        if hex_part.is_empty() {
            self.error_manager.add_lexical_error(
                LexicalErrorType::InvalidNumericFormat,
                "Hex literal '0x' has no digits".to_string(),
                start_line, start_column, None, None,
            );
            if self.should_terminate() {
                return Err(format!("Empty hex literal at line {}, col {}", start_line, start_column));
            }
            return Ok(Some(Token::new(
                TokenType::Error("Empty hex literal".to_string()),
                start_line, start_column, self.current_section,
            )));
        }

        if has_long_suffix {
            return match i64::from_str_radix(&hex_part, 16) {
                Ok(v) => Ok(Some(Token::new(
                    TokenType::Long(v), start_line, start_column, self.current_section,
                ))),
                Err(_) => {
                    self.error_manager.add_lexical_error(
                        LexicalErrorType::InvalidNumericFormat,
                        format!("Invalid hex literal: 0x{}", hex_part),
                        start_line, start_column, None, None,
                    );
                    if self.should_terminate() {
                        return Err(format!("Invalid hex literal: 0x{}", hex_part));
                    }
                    Ok(Some(Token::new(
                        TokenType::Error(format!("Invalid hex: 0x{}", hex_part)),
                        start_line, start_column, self.current_section,
                    )))
                }
            };
        }

        // Try i32 first, auto-promote to i64 on overflow
        if let Ok(v) = i32::from_str_radix(&hex_part, 16) {
            return Ok(Some(Token::new(
                TokenType::Integer(v), start_line, start_column, self.current_section,
            )));
        }
        if let Ok(v) = i64::from_str_radix(&hex_part, 16) {
            return Ok(Some(Token::new(
                TokenType::Long(v), start_line, start_column, self.current_section,
            )));
        }

        self.error_manager.add_lexical_error(
            LexicalErrorType::InvalidNumericFormat,
            format!("Invalid hex literal: 0x{}", hex_part),
            start_line, start_column, None, None,
        );
        if self.should_terminate() {
            return Err(format!("Invalid hex literal: 0x{}", hex_part));
        }
        Ok(Some(Token::new(
            TokenType::Error(format!("Invalid hex: 0x{}", hex_part)),
            start_line, start_column, self.current_section,
        )))
    }

    // ── Binary literals: 0b … ────────────────────────────────────────────────
    // Digits: 0 and 1 only. Accepts underscore separators. Accepts L suffix
    // with lookahead guard. Fits i32 → Integer. Overflows i32 → Long.
    //   0b1010           → Integer(10)
    //   0b1111_0000      → Integer(240)
    //   0b1_0000_0000L   → Long(256)
    //   0B101            → Integer(5)

    fn scan_binary_literal(&self, state: &mut TokenizerState) -> Result<Option<Token>, String> {
        let start_column = state.column;
        let start_line   = state.line;
        state.advance(self.input); // '0'
        state.advance(self.input); // 'b' / 'B'

        let bin_start      = state.position;
        let bytes          = self.input;
        let mut has_digits = false;

        while !state.is_at_end() {
            let b = bytes[state.position];
            match b {
                b'0' | b'1' => { has_digits = true; state.advance(self.input); }
                b'_'        => { state.advance(self.input); } // separator — skip
                _           => break,
            }
        }

        if !has_digits {
            self.error_manager.add_lexical_error(
                LexicalErrorType::InvalidNumericFormat,
                "Binary literal '0b' has no digits".to_string(),
                start_line, start_column, None, None,
            );
            if self.should_terminate() {
                return Err(format!("Empty binary literal at line {}, col {}", start_line, start_column));
            }
            return Ok(Some(Token::new(
                TokenType::Error("Empty binary literal".to_string()),
                start_line, start_column, self.current_section,
            )));
        }

        // Check L / l suffix with lookahead guard
        let has_long_suffix = !state.is_at_end() && {
            let nb = bytes[state.position];
            if (nb == b'L' || nb == b'l') && !self.is_ident_cont_at(state.position + 1) {
                state.advance(self.input);
                true
            } else {
                false
            }
        };

        // Extract raw and strip underscores
        let bin_digit_len = state.position - bin_start - if has_long_suffix { 1 } else { 0 };
        let raw      = self.slice_at(bin_start, bin_digit_len);
        let clean: String = raw.chars().filter(|&c| c != '_' && c != 'L' && c != 'l').collect();

        if has_long_suffix {
            return match i64::from_str_radix(&clean, 2) {
                Ok(v) => Ok(Some(Token::new(
                    TokenType::Long(v), start_line, start_column, self.current_section,
                ))),
                Err(_) => {
                    self.error_manager.add_lexical_error(
                        LexicalErrorType::InvalidNumericFormat,
                        format!("Invalid binary literal: 0b{}", clean),
                        start_line, start_column, None, None,
                    );
                    if self.should_terminate() {
                        return Err(format!("Invalid binary literal: 0b{}", clean));
                    }
                    Ok(Some(Token::new(
                        TokenType::Error(format!("Invalid binary: 0b{}", clean)),
                        start_line, start_column, self.current_section,
                    )))
                }
            };
        }

        // No suffix — try i32, auto-promote to i64 on overflow
        match i64::from_str_radix(&clean, 2) {
            Ok(v) if v <= i32::MAX as i64 && v >= i32::MIN as i64 => Ok(Some(Token::new(
                TokenType::Integer(v as i32), start_line, start_column, self.current_section,
            ))),
            Ok(v) => Ok(Some(Token::new(
                TokenType::Long(v), start_line, start_column, self.current_section,
            ))),
            Err(_) => {
                self.error_manager.add_lexical_error(
                    LexicalErrorType::InvalidNumericFormat,
                    format!("Invalid binary literal: 0b{}", clean),
                    start_line, start_column, None, None,
                );
                if self.should_terminate() {
                    return Err(format!("Invalid binary literal: 0b{}", clean));
                }
                Ok(Some(Token::new(
                    TokenType::Error(format!("Invalid binary: 0b{}", clean)),
                    start_line, start_column, self.current_section,
                )))
            }
        }
    }

    // ── Hex color ─────────────────────────────────────────────────────────────

    fn scan_hex_color(&self, state: &mut TokenizerState) -> Token {
        let start_column = state.column;
        let start_line   = state.line;
        let start_pos    = state.position;
        let bytes = self.input;
        // `#` and the hex digits are never a newline: move the position once at the end.
        let mut pos = start_pos + 1; // past '#'
        while pos < bytes.len() && HEX_DIGIT[bytes[pos] as usize] && (pos - start_pos) < 9 {
            pos += 1;
        }
        state.column  += pos - start_pos;
        state.position = pos;
        let hex_value = self.slice_at(start_pos, pos - start_pos).to_string();
        Token::new(TokenType::HexColor(hex_value), start_line, start_column, self.current_section)
    }

    // ── Multi-char operators ──────────────────────────────────────────────────

    fn try_scan_multi_char_operator(&self, state: &mut TokenizerState) -> Option<Token> {
        if state.is_at_end() { return None; }
        let start_column = state.column;
        let start_line   = state.line;
        let current      = state.peek(self.input);
        let next         = state.peek_next(self.input);

        if state.position + 2 < state.input_length {
            let third = state.peek_at(self.input, 2);
            if let Some(tt) = operator_type3(current as u8, next as u8, third as u8) {
                state.advance(self.input); state.advance(self.input); state.advance(self.input);
                return Some(Token::new(tt, start_line, start_column, self.current_section));
            }
        }

        if let Some(tt) = operator_type2(current as u8, next as u8) {
            state.advance(self.input); state.advance(self.input);
            return Some(Token::new(tt, start_line, start_column, self.current_section));
        }
        None
    }
}

// ── Identifier scanning ───────────────────────────────────────────────────────

impl<'src> Tokenizer<'src> {
    fn scan_identifier_or_keyword(&self, state: &mut TokenizerState) -> Token {
        let start_column = state.column;
        let start_line   = state.line;
        let start_pos    = state.position;
        let bytes        = self.input;
        let len          = bytes.len();

        // The identifier bytes are never a newline, so the column moves by the length and the
        // line not at all: the position is kept in a local and written back once.
        let in_expression_ctx = matches!(self.current_section, SectionId::QuickFuncs);
        let mut pos = start_pos;
        while pos < len {
            let b = bytes[pos];
            if IDENT_CONT[b as usize] {
                pos += 1;
            } else if b == b'-' {
                let next_pos           = pos + 1;
                let valid_continuation = next_pos < len && ALPHA_UNDERSCORE[bytes[next_pos] as usize];
                if !in_expression_ctx && valid_continuation { pos += 1; }
                else { break; }
            } else {
                break;
            }
        }
        state.position = pos;
        state.column  += pos - start_pos;

        let identifier = self.slice_at(start_pos, pos - start_pos);

        if let Some(keyword) = keyword_token(identifier) {
            return Token::new(keyword, start_line, start_column, self.current_section);
        }
        Token::new(
            TokenType::Identifier(TokenText::new(identifier)),
            start_line, start_column, self.current_section,
        )
    }

    #[inline]
    fn is_valid_prefixed_constructor(&self, state: &TokenizerState) -> bool {
        if state.position + 1 >= state.input_length { return false; }
        matches!(state.peek(self.input), 'b' | 't' | 'r')
    }

    fn scan_prefixed_constructor(&mut self, state: &mut TokenizerState) -> Token {
        let start_column = state.column;
        let start_line   = state.line;
        let prefix       = state.advance(self.input);
        state.advance(self.input); // ':'

        let constructor_type = match prefix {
            'b' => "BLOB_CONSTRUCTOR",
            't' => "TUPLE_CONSTRUCTOR",
            'r' => "REGEX_CONSTRUCTOR",
            _   => "UNKNOWN_CONSTRUCTOR",
        };

        self.prefixed_constructors_found.push(PrefixedConstructorInfo {
            constructor_type: constructor_type.to_string(),
            prefix:           prefix.to_string(),
            line:             start_line,
            column:           start_column,
            section:          self.current_section,
        });

        let token_type = match prefix {
            'b' => TokenType::BlobConstructor("".to_string()),
            't' => TokenType::TupleConstructor("".to_string()),
            'r' => TokenType::RegexConstructor("".to_string()),
            _   => TokenType::Error(format!("Unknown constructor: {}", prefix)),
        };
        Token::new(token_type, start_line, start_column, self.current_section)
    }

    fn scan_single_character(&self, state: &mut TokenizerState) -> Result<Option<Token>, String> {
        let start_column = state.column;
        let start_line   = state.line;
        let symbol       = state.advance(self.input);

        let token_type = match symbol {
            '+' => TokenType::ArithmeticOp("+"),
            '-' => TokenType::ArithmeticOp("-"),
            '*' => TokenType::ArithmeticOp("*"),
            '/' => TokenType::ArithmeticOp("/"),
            '%' => TokenType::ArithmeticOp("%"),
            '^' => TokenType::BitwiseOp("^"),
            '&' => TokenType::BitwiseOp("&"),
            '|' => TokenType::BitwiseOp("|"),
            '<' | '>' | '=' | '!' => TokenType::Symbol(symbol),
            _ if !symbol.is_control() && !symbol.is_whitespace() => TokenType::Symbol(symbol),
            _ => {
                let msg = if self.debug_config.is_enabled {
                    format!("Unexpected character: '{}' (0x{:X})", symbol, symbol as u32)
                } else {
                    "Unexpected character".to_string()
                };
                self.error_manager.add_lexical_error(
                    LexicalErrorType::InvalidCharacter, msg.clone(),
                    start_line, start_column, None, None,
                );
                if self.should_terminate() {
                    return Err(format!("Invalid character at line {}, col {}: '{}'", start_line, start_column, symbol));
                }
                TokenType::Error(format!("Invalid character: '{}'", symbol))
            }
        };
        Ok(Some(Token::new(token_type, start_line, start_column, self.current_section)))
    }

    // ── Debug analysis ────────────────────────────────────────────────────────

    fn analyze_token_sequences(&mut self) {
        let len = self.token_pool.len();
        for i in 0..len.saturating_sub(2) {
            let (t1_section, t1_type_is_upper_ident) = {
                let t1 = &self.token_pool[i];
                let is_candidate = if let TokenType::Identifier(id) = &t1.token_type {
                    self.could_be_static_object(id)
                } else { false };
                (t1.section, is_candidate)
            };
            if !t1_type_is_upper_ident { continue; }
            let is_dot = matches!(self.token_pool[i + 1].token_type, TokenType::Symbol('.'));
            if !is_dot { continue; }
            if let TokenType::Identifier(method_name) = &self.token_pool[i + 2].token_type {
                let object_name = if let TokenType::Identifier(n) = &self.token_pool[i].token_type {
                    n.to_string()
                } else { continue };
                self.static_calls_found.push(StaticCallInfo {
                    object_name, method_name: method_name.to_string(),
                    line: self.token_pool[i].line, column: self.token_pool[i].column,
                    section: t1_section, token_index: i,
                });
            }
        }
    }

    #[inline]
    fn could_be_static_object(&self, identifier: &str) -> bool {
        !identifier.is_empty()
            && identifier.chars().next().unwrap().is_uppercase()
            && identifier != "Dix"
    }

    fn create_metadata(&self) -> TokenizationMetadata {
        let sections_detected = self.get_sections_from_tokens();
        let potential_builtin_calls = if self.debug_config.is_testing {
            self.analyze_potential_builtin_calls()
        } else { 0 };

        TokenizationMetadata {
            version:                     "1.0.0".to_string(),
            total_lines:                 self.token_pool.last().map(|t| t.line).unwrap_or(1),
            total_tokens:                self.token_pool.len().saturating_sub(1),
            sections_detected,
            prefixed_constructors_found: self.prefixed_constructors_found.len(),
            blob_constructors:           self.prefixed_constructors_found.iter()
                                             .filter(|p| p.constructor_type == "BLOB_CONSTRUCTOR").count(),
            tuple_constructors:          self.prefixed_constructors_found.iter()
                                             .filter(|p| p.constructor_type == "TUPLE_CONSTRUCTOR").count(),
            regex_constructors:          self.prefixed_constructors_found.iter()
                                             .filter(|p| p.constructor_type == "REGEX_CONSTRUCTOR").count(),
            static_calls_found:          self.static_calls_found.len(),
            potential_builtin_calls,
        }
    }

    fn get_sections_from_tokens(&self) -> Vec<String> {
        let mut sections: Vec<String> = Vec::new();
        for token in &self.token_pool {
            // Only these token types can name a section; skip the rest without the call.
            if !matches!(
                token.token_type,
                TokenType::SectionConfig | TokenType::SectionDLM | TokenType::SectionEnums
                    | TokenType::SectionImports | TokenType::SectionQuickFuncs
                    | TokenType::SectionData | TokenType::SectionSecurity
                    | TokenType::SectionRaw | TokenType::SectionSchema | TokenType::Keyword(_)
            ) { continue; }
            if let Some(s) = token.token_type.get_section_context() {
                let owned = s.to_string();
                if !sections.contains(&owned) { sections.push(owned); }
            }
        }
        sections
    }

    fn analyze_potential_builtin_calls(&self) -> usize {
        let len   = self.token_pool.len();
        let mut n = 0usize;
        for i in 0..len.saturating_sub(3) {
            if let (
                TokenType::Symbol('.'),
                TokenType::Identifier(_),
                TokenType::Symbol('('),
            ) = (
                &self.token_pool[i + 1].token_type,
                &self.token_pool[i + 2].token_type,
                &self.token_pool[i + 3].token_type,
            ) { n += 1; }
        }
        n
    }
}

// ── Public result types ───────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct TokenizationResult {
    pub tokens:                Vec<Token>,
    pub metadata:              TokenizationMetadata,
    pub prefixed_constructors: Vec<PrefixedConstructorInfo>,
    pub static_calls:          Vec<StaticCallInfo>,
}

#[derive(Debug, Clone)]
pub struct TokenizationMetadata {
    pub version:                     String,
    pub total_lines:                 usize,
    pub total_tokens:                usize,
    pub sections_detected:           Vec<String>,
    pub prefixed_constructors_found: usize,
    pub blob_constructors:           usize,
    pub tuple_constructors:          usize,
    pub regex_constructors:          usize,
    pub static_calls_found:          usize,
    pub potential_builtin_calls:     usize,
}

#[derive(Debug, Clone)]
pub struct PrefixedConstructorInfo {
    pub constructor_type: String,
    pub prefix:           String,
    pub line:             usize,
    pub column:           usize,
    pub section:          SectionId,
}

#[derive(Debug, Clone)]
pub struct StaticCallInfo {
    pub object_name:  String,
    pub method_name:  String,
    pub line:         usize,
    pub column:       usize,
    pub section:      SectionId,
    pub token_index:  usize,
    }

// ── Compact scanning ──────────────────────────────────────────────────────────

/// Bytes that can continue a number: the rest of a numeric literal's forms (an exponent, a suffix,
/// an underscore, a date or timestamp, a second dot). A plain number is only emitted compact when
/// the byte after it is not one of these.
static NUMBER_CONTINUES: [bool; 256] = {
    let mut t = [false; 256];
    let mut i = 0usize;
    while i < 256 {
        let b = i as u8;
        t[i] = (b >= b'0' && b <= b'9') || (b >= b'A' && b <= b'Z') || (b >= b'a' && b <= b'z')
            || b == b'_' || b == b'.' || b == b':' || b == b'+' || b == b'-';
        i += 1;
    }
    t
};

impl<'src> Tokenizer<'src> {
    /// Unit tests only: scan compact entries as other builds do. With the testing mode on,
    /// which every unit test has, `tokenize_compact` stores full tokens instead.
    #[cfg(test)]
    pub(crate) fn without_testing_mode(mut self) -> Self {
        self.debug_config.is_testing = false;
        self
    }

    /// Scans the whole input into compact tokens: a kind and a byte span each, no text copied and
    /// no number parsed. See [`CompactTokens`].
    ///
    /// `CompactTokens::to_tokens` rebuilds exactly what [`tokenize`](Self::tokenize) returns. The
    /// forms that are not common and plain are scanned by the same code `tokenize` runs and kept as
    /// finished tokens, so only the plain forms have a second implementation, in `scan_compact`.
    ///
    /// # Examples
    ///
    /// ```
    /// use dixscript::Compiler::Core::Config::OperationalSettings;
    /// use dixscript::Compiler::Core::Tokenizer::{RawKind, Tokenizer};
    ///
    /// let settings = OperationalSettings::default();
    /// let source = "@DATA(\n  speed = 12.5\n)";
    ///
    /// // A kind and a byte span per token, ending with `Eof`; the text is cut from the source
    /// // only when asked for.
    /// let compact = Tokenizer::new(source, &settings).tokenize_compact();
    /// let words: Vec<&str> = compact
    ///     .tokens
    ///     .iter()
    ///     .filter(|t| t.kind == RawKind::Identifier)
    ///     .map(|t| compact.text_of(t))
    ///     .collect();
    /// assert_eq!(words, ["speed"]);
    /// assert_eq!(compact.tokens.last().map(|t| t.kind), Some(RawKind::Eof));
    ///
    /// // ... or the tokens `tokenize` returns, exactly.
    /// let rich = Tokenizer::new(source, &settings).tokenize();
    /// assert_eq!(compact.to_tokens().tokens, rich.tokens);
    /// ```
    pub fn tokenize_compact(mut self) -> CompactTokens<'src> {
        // Two modes change what a token means and are left to the full scanner: the testing
        // analysis (it reads the finished token pool) and gating of tokens by language version.
        if self.debug_config.is_testing || !self.version_allows_all_tokens {
            let (input, text) = (self.input, self.text);
            return CompactTokens::from_result(self.tokenize(), input, text);
        }

        let bytes = self.input;
        let input_len = bytes.len();
        let mut state = TokenizerState::new(input_len);
        let mut recovery_attempts   = 0usize;
        let mut last_error_position = usize::MAX;
        let mut rich: Vec<Token> = Vec::new();
        let mut sections_seen: Vec<String> = Vec::new();
        self.raw_pool.reserve_exact(self.estimated_tokens);

        loop {
            // Most tokens follow the previous one directly (`(` then a word): no call for those.
            if state.position < input_len && WHITESPACE[bytes[state.position] as usize] {
                self.skip_whitespace(&mut state);
            }
            if state.position >= input_len { break; }

            let (line, column, section) = (state.line, state.column, self.current_section);
            if let Some((kind, start, end)) = self.scan_compact(&mut state) {
                recovery_attempts = 0;
                self.raw_pool.push(RawToken { kind, section, start, end, line: line as u32, column: column as u32 });
                continue;
            }
            // Numbers with a suffix, dates, radix literals and colors: `scan_compact` refuses
            // them, and they go straight to their own scanners instead of the general slow
            // path.  Kept here rather than inside `scan_compact`, whose code they would slow.
            let literal = match self.input[state.position] {
                b'0' if matches!(self.input.get(state.position + 1), Some(b'x' | b'X')) => {
                    self.scan_compact_radix(&mut state, 16)
                }
                b'0' if matches!(self.input.get(state.position + 1), Some(b'b' | b'B')) => {
                    self.scan_compact_radix(&mut state, 2)
                }
                b'0'..=b'9' => match self.scan_compact_iso_date(&mut state) {
                    Some(token) => Some(token),
                    None => self.scan_compact_number_forms(&mut state),
                },
                b'-' if self.input.get(state.position + 1).map_or(false, |&d| DIGIT[d as usize]) => {
                    self.scan_compact_number_forms(&mut state)
                }
                b'#' => Some(self.scan_compact_hex_color(&mut state)),
                _ => None,
            };
            if let Some((kind, start, end)) = literal {
                recovery_attempts = 0;
                self.raw_pool.push(RawToken { kind, section, start, end, line: line as u32, column: column as u32 });
                continue;
            }
            if !self.compact_slow_path(
                &mut state, &mut rich, &mut sections_seen, &mut recovery_attempts, &mut last_error_position,
                line, column, section,
            ) {
                break;
            }
        }

        self.raw_pool.push(RawToken {
            kind: RawKind::Eof, section: SectionId::None,
            start: state.position as u32, end: state.position as u32,
            line: state.line as u32, column: state.column as u32,
        });

        let metadata = self.create_metadata_compact(&rich, sections_seen);
        CompactTokens {
            tokens:                self.raw_pool,
            metadata,
            prefixed_constructors: self.prefixed_constructors_found,
            static_calls:          self.static_calls_found,
            rich,
            input:                 bytes,
            text:                  self.text,
        }
    }

    /// Everything `tokenize_compact` does for a token that `scan_compact` refused: a string with an
    /// escape, a number with a suffix, an exponent or the shape of a date or a timestamp, a hex
    /// color, a block comment, a backtick string, a `$` string where the section allows one, a hex or
    /// binary number, a number with separators or too long for the plain scanner, a prefixed
    /// constructor, or a section header (all scanned here, compactly), or the full scanner's token (stored as a
    /// [`RawKind::Rich`] entry), with the full scanner's error handling and recovery. Returns
    /// `false` when tokenization has to stop.
    ///
    /// This is a function of its own so that the loop in `tokenize_compact`, which runs for every
    /// token, holds only the compact path: the slow path used to sit in the loop, and its values
    /// competed with the loop's for registers.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn compact_slow_path(
        &mut self,
        state: &mut TokenizerState,
        rich: &mut Vec<Token>,
        sections_seen: &mut Vec<String>,
        recovery_attempts: &mut usize,
        last_error_position: &mut usize,
        line: usize,
        column: usize,
        section: SectionId,
    ) -> bool {
        let first = self.input[state.position];
        if first == b'@' && self.scan_compact_section(state, sections_seen, line, column) {
            *recovery_attempts = 0;
            return true;
        }
        let compact = match first {
            b'"' | b'\'' => self.scan_compact_escaped_string(state),
            b'b' | b't' | b'r'
                if self.input.get(state.position + 1) == Some(&b':')
                    && self.input.get(state.position + 2) == Some(&b'(') =>
            {
                Some(self.scan_compact_constructor(state))
            }
            b'/' if self.input.get(state.position + 1) == Some(&b'*') => self.scan_compact_block_comment(state),
            b'`' => self.scan_compact_raw_string(state),
            b'$' if self.is_advanced_section()
                && matches!(self.input.get(state.position + 1), Some(b'"' | b'\'')) =>
            {
                self.scan_compact_interpolated_string(state)
            }
            _    => None,
        };
        if let Some((kind, start, end)) = compact {
            *recovery_attempts = 0;
            self.raw_pool.push(RawToken { kind, section, start, end, line: line as u32, column: column as u32 });
            return true;
        }

        match self.scan_token_fallback(state) {
            Ok(Some(token)) => {
                *recovery_attempts = 0;
                self.update_section_context(&token);
                if let Some(name) = token.token_type.get_section_context() { log_section(sections_seen, name); }
                self.raw_pool.push(RawToken {
                    kind: RawKind::Rich, section: token.section,
                    start: rich.len() as u32, end: 0,
                    line: token.line as u32, column: token.column as u32,
                });
                rich.push(token);
            }
            Ok(None) => {}
            Err(err_msg) => {
                self.handle_tokenization_error(&err_msg, state, recovery_attempts, last_error_position);
                if self.should_terminate() { return false; }
                if self.supports_recovery() {
                    if *recovery_attempts >= MAX_RECOVERY_ATTEMPTS {
                        self.error_manager.add_lexical_error(
                            LexicalErrorType::InvalidCharacter,
                            "Maximum recovery attempts exceeded — aborting tokenization".to_string(),
                            state.line, state.column, None, None,
                        );
                        return false;
                    }
                    return self.attempt_recovery(state);
                }
                if self.should_continue() {
                    let error_token = Token::new(
                        TokenType::Error(err_msg.clone()),
                        state.line, state.column, self.current_section,
                    );
                    self.raw_pool.push(RawToken {
                        kind: RawKind::Rich, section: error_token.section,
                        start: rich.len() as u32, end: 0,
                        line: error_token.line as u32, column: error_token.column as u32,
                    });
                    rich.push(error_token);
                    return self.skip_to_next_valid_token(state);
                }
            }
        }
        true
    }

    /// The metadata `create_metadata` would build from the finished stream. Only the full scanner
    /// can produce a section token, so the section list comes from `rich` alone.
    fn create_metadata_compact(&self, rich: &[Token], sections_seen: Vec<String>) -> TokenizationMetadata {
        let mut sections: Vec<String> = sections_seen;
        for token in rich {
            if let Some(s) = token.token_type.get_section_context() {
                let owned = s.to_string();
                if !sections.contains(&owned) { sections.push(owned); }
            }
        }
        let last_line = self.raw_pool.last().map(|t| t.line as usize).unwrap_or(1);
        TokenizationMetadata {
            version:                     "1.0.0".to_string(),
            total_lines:                 last_line,
            total_tokens:                self.raw_pool.len().saturating_sub(1),
            sections_detected:           sections,
            prefixed_constructors_found: self.prefixed_constructors_found.len(),
            blob_constructors:           self.prefixed_constructors_found.iter()
                                             .filter(|p| p.constructor_type == "BLOB_CONSTRUCTOR").count(),
            tuple_constructors:          self.prefixed_constructors_found.iter()
                                             .filter(|p| p.constructor_type == "TUPLE_CONSTRUCTOR").count(),
            regex_constructors:          self.prefixed_constructors_found.iter()
                                             .filter(|p| p.constructor_type == "REGEX_CONSTRUCTOR").count(),
            static_calls_found:          self.static_calls_found.len(),
            potential_builtin_calls:     0,
        }
    }

    /// Scans one token if it is a common, plain form; `None` (with `state` untouched) otherwise.
    /// Returns the kind and the span to record.
    ///
    /// Each arm does what the full scanner does for the same input, and only for inputs where the
    /// full scanner's answer is certain: every doubtful input (an escape, a suffix, an exponent, a
    /// `0x`, a section, a constructor) returns `None` and takes the full scanner.
    #[inline(always)]
    fn scan_compact(&self, state: &mut TokenizerState) -> Option<(RawKind, u32, u32)> {
        let bytes = self.input;
        let len   = bytes.len();
        let pos   = state.position;
        let b     = bytes[pos];

        match START_CLASS[b as usize] {
            START_SINGLE => {
                if b > 0x20 && b < 0x7F {
                    state.position = pos + 1;
                    state.column  += 1;
                    return Some((RawKind::Symbol, pos as u32, pos as u32 + 1));
                }
                None
            }
            START_IDENT => {
                if matches!(b, b'b' | b't' | b'r') && bytes.get(pos + 1) == Some(&b':') && bytes.get(pos + 2) == Some(&b'(') {
                    return None;
                }
                let in_expression_ctx = matches!(self.current_section, SectionId::QuickFuncs);
                let mut end = pos;
                loop {
                    end += ident_run(bytes, end);
                    // A `-` followed by a letter or `_` continues the word (`kebab-case`), except
                    // in an expression, where it is a minus.
                    if !in_expression_ctx
                        && end + 1 < len
                        && bytes[end] == b'-'
                        && ALPHA_UNDERSCORE[bytes[end + 1] as usize]
                    {
                        end += 1;
                    } else {
                        break;
                    }
                }
                state.position = end;
                state.column  += end - pos;
                let kind = keyword_kind(&bytes[pos..end]);
                Some((kind, pos as u32, end as u32))
            }
            START_DIGIT => self.scan_compact_number(state),
            _ => match b {
                b'"' | b'\'' => {
                    // A string with no escape and no newline before its closing quote. One with
                    // an escape is `scan_compact_escaped_string`'s, called from the loop.
                    let found = memchr::memchr3(b, b'\\', b'\n', &bytes[pos + 1..])?;
                    if bytes[pos + 1 + found] != b { return None; }
                    state.position = pos + found + 2;
                    state.column  += found + 2;
                    let kind = if b == b'"' { RawKind::String } else { RawKind::StringSingle };
                    Some((kind, pos as u32 + 1, (pos + 1 + found) as u32))
                }
                b'-' if bytes.get(pos + 1).map_or(false, |n| DIGIT[*n as usize]) => self.scan_compact_number(state),
                b'/' if bytes.get(pos + 1) == Some(&b'/') => {
                    // A line comment: the text after `//`, and the newline that ends it is consumed.
                    let content = pos + 2;
                    match memchr::memchr(b'\n', &bytes[content..]) {
                        Some(offset) => {
                            state.position = content + offset + 1;
                            state.line   += 1;
                            state.column  = 1;
                            Some((RawKind::Comment, content as u32, (content + offset) as u32))
                        }
                        None => {
                            state.position = len;
                            state.column  += 2;
                            Some((RawKind::Comment, content as u32, len as u32))
                        }
                    }
                }
                b'/' if bytes.get(pos + 1) == Some(&b'*') => None,
                // A `0` starts a decimal literal like `1`-`9` do. `0x` and `0b` start hex and binary
                // literals, which the full scanner reads: they come back here as `None` because a
                // letter after the digits continues a number (`NUMBER_CONTINUES`).
                b'0' => self.scan_compact_number(state),
                b'{' => {
                    // A raw block (`content -> { ... }` in a raw section) is the full scanner's;
                    // everywhere else `{` is an ordinary symbol.
                    if self.current_section == SectionId::Raw && self.just_saw_content_arrow() {
                        None
                    } else {
                        state.position = pos + 1;
                        state.column  += 1;
                        Some((RawKind::Symbol, pos as u32, pos as u32 + 1))
                    }
                }
                b'#' | b'@' | b'`' | b'$' => None,
                _ => {
                    // The rest of the chain bytes are operators and symbols: a three character
                    // operator, a two character one, or a single character.
                    if pos + 1 >= len || !OP_SECOND[bytes[pos + 1] as usize] {
                        // The common case: nothing follows that could make an operator.
                        state.position = pos + 1;
                        state.column  += 1;
                        let kind = match b {
                            b'+' | b'-' | b'*' | b'/' | b'%' => RawKind::Arith1,
                            b'^' | b'&' | b'|'               => RawKind::Bitwise1,
                            _                                => RawKind::Symbol,
                        };
                        return Some((kind, pos as u32, pos as u32 + 1));
                    }
                    if pos + 2 < len && operator_type3(b, bytes[pos + 1], bytes[pos + 2]).is_some() {
                        state.position = pos + 3;
                        state.column  += 3;
                        return Some((RawKind::Operator, pos as u32, pos as u32 + 3));
                    }
                    if pos + 1 < len && operator_type2(b, bytes[pos + 1]).is_some() {
                        state.position = pos + 2;
                        state.column  += 2;
                        return Some((RawKind::Operator, pos as u32, pos as u32 + 2));
                    }
                    state.position = pos + 1;
                    state.column  += 1;
                    let kind = match b {
                        b'+' | b'-' | b'*' | b'/' | b'%' => RawKind::Arith1,
                        b'^' | b'&' | b'|'               => RawKind::Bitwise1,
                        _                                => RawKind::Symbol,
                    };
                    Some((kind, pos as u32, pos as u32 + 1))
                }
            },
        }
    }

    /// A string with at least one escape, at `state.position` (a quote), when `scan_compact` has
    /// refused it; `None` (with `state` untouched) for anything else. A backslash and the byte
    /// after it are skipped as a pair, which is what the full scanner does while it builds the
    /// text; `CompactTokens::to_tokens` builds the text from the span. A newline before the closing
    /// quote, or a backslash at the very end of the input, is an unterminated string: the full
    /// scanner's, so `None`. Kept out of `scan_compact` on purpose: a second call site there
    /// changed the code the compiler generated for the plain forms.
    #[inline(never)]
    fn scan_compact_escaped_string(&self, state: &mut TokenizerState) -> Option<(RawKind, u32, u32)> {
        let bytes = self.input;
        let pos   = state.position;
        let quote = bytes[pos];
        let mut found = pos + 1 + memchr::memchr3(quote, b'\\', b'\n', &bytes[pos + 1..])?;
        loop {
            if bytes[found] != b'\\' || found + 1 >= bytes.len() { return None; }
            let at = found + 2;
            found = at + memchr::memchr3(quote, b'\\', b'\n', &bytes[at..])?;
            if bytes[found] == quote {
                state.position = found + 1;
                state.column  += found + 1 - pos;
                let kind = if quote == b'"' { RawKind::StringEscaped } else { RawKind::StringSingleEscaped };
                return Some((kind, pos as u32 + 1, found as u32));
            }
        }
    }

    /// A `/* ... */` comment at `state.position`, when its end is in the input; `None` (with `state`
    /// untouched) for an unterminated one, which the full scanner reports. The span is the text
    /// between the delimiters, as the full scanner's comment token has it, and the kind is
    /// [`RawKind::Comment`], the same as for `//`. The search for `*/` starts after the `/*`, so
    /// `/*/` is not a comment that ends where it starts.
    ///
    /// The line grows by the newlines of the text. After a newline the column is the distance from
    /// the last one to the end of the closing delimiter, plus one; with none it grows by the text
    /// and the four delimiter bytes. Both are `scan_multi_line_comment`'s.
    #[inline(never)]
    fn scan_compact_block_comment(&self, state: &mut TokenizerState) -> Option<(RawKind, u32, u32)> {
        let bytes   = self.input;
        let content = state.position + 2;
        let end     = content + memchr::memmem::find(&bytes[content..], b"*/")?;
        let body    = &bytes[content..end];
        match memchr::memrchr(b'\n', body) {
            Some(last) => {
                state.line  += memchr::memchr_iter(b'\n', body).count();
                state.column = end - (content + last) + 2;
            }
            None => state.column += (end - content) + 4,
        }
        state.position = end + 2;
        Some((RawKind::Comment, content as u32, end as u32))
    }

    /// A backtick string at `state.position`, when its closing backtick is in the input; `None`
    /// (with `state` untouched) for an unterminated one. No escape is processed and a newline is
    /// allowed, so the text is the span as it is and the kind is [`RawKind::String`], the same as
    /// for `"..."`. Line and column as for a block comment, with one delimiter byte on each side.
    #[inline(never)]
    fn scan_compact_raw_string(&self, state: &mut TokenizerState) -> Option<(RawKind, u32, u32)> {
        let bytes   = self.input;
        let content = state.position + 1;
        let end     = content + memchr::memchr(b'`', &bytes[content..])?;
        let body    = &bytes[content..end];
        match memchr::memrchr(b'\n', body) {
            Some(last) => {
                state.line  += memchr::memchr_iter(b'\n', body).count();
                state.column = end - (content + last) + 1;
            }
            None => state.column += (end - content) + 2,
        }
        state.position = end + 1;
        Some((RawKind::String, content as u32, end as u32))
    }

    /// A `$"..."` or `$'...'` string at `state.position` (the caller checked the section and the
    /// quote), when its closing quote is in the input; `None` (with `state` untouched) when it is
    /// not, and for a backslash at the very end: the full scanner's end of input, with its checks.
    /// The span is the raw text between the quotes. The end is the first quote outside braces: a
    /// backslash and the byte after it are skipped as a pair, `{` opens a level, and `}` closes one
    /// if there is one. `CompactTokens::to_tokens` builds the text from the span.
    ///
    /// A newline is allowed, and counts as in `scan_interpolated_string` (which advances over every
    /// byte): the line grows by the newlines of the text, and after the last one the column is the
    /// distance from it to the closing quote, plus one; with none it grows by the text and the three
    /// delimiter bytes.
    #[inline(never)]
    fn scan_compact_interpolated_string(&self, state: &mut TokenizerState) -> Option<(RawKind, u32, u32)> {
        let bytes   = self.input;
        let len     = bytes.len();
        let quote   = bytes[state.position + 1];
        let content = state.position + 2;
        let mut depth = 0u32;
        let mut pos = content;
        loop {
            if pos >= len { return None; }
            let b = bytes[pos];
            if b == quote && depth == 0 { break; }
            match b {
                b'{'  => depth += 1,
                b'}'  => depth = depth.saturating_sub(1),
                b'\\' => {
                    if pos + 1 >= len { return None; }
                    pos += 1;
                }
                _ => {}
            }
            pos += 1;
        }
        let body = &bytes[content..pos];
        match memchr::memrchr(b'\n', body) {
            Some(last) => {
                state.line  += memchr::memchr_iter(b'\n', body).count();
                state.column = pos - (content + last) + 1;
            }
            None => state.column += (pos - content) + 3,
        }
        state.position = pos + 1;
        Some((RawKind::InterpolatedString, content as u32, pos as u32))
    }

    /// A hex color at `state.position` (a `#`): the `#` and up to eight hex digits, exactly the
    /// full scanner's `scan_hex_color` (which has no failure case, so this has none either).
    #[inline(never)]
    fn scan_compact_hex_color(&self, state: &mut TokenizerState) -> (RawKind, u32, u32) {
        let bytes = self.input;
        let start = state.position;
        let mut pos = start + 1;
        // `#RRGGBB`, the usual shape: six digits and a byte that is not one, in one test.
        let hex = |b: u8| HEX_DIGIT[b as usize];
        match bytes.get(start + 1..start + 8) {
            Some(c) if hex(c[0]) & hex(c[1]) & hex(c[2]) & hex(c[3]) & hex(c[4]) & hex(c[5]) & !hex(c[6]) => pos = start + 7,
            _ => {
                while pos < bytes.len() && hex(bytes[pos]) && (pos - start) < 9 {
                    pos += 1;
                }
            }
        }
        state.column  += pos - start;
        state.position = pos;
        (RawKind::HexColor, start as u32, pos as u32)
    }

    /// The numbers `scan_compact_number` refuses because a byte after the digits continues them,
    /// or because they are too long, when they have one of the shapes below; `None` (with `state`
    /// untouched) for the rest, which the full scanner reads. `state.position` is a digit, or a `-`
    /// and then a digit.
    ///
    /// - `0x` and `0b`: see `scan_compact_radix`.
    /// - `[-]digits[.digits]f` or `F`: a [`RawKind::Float`]. The span is the number, the suffix is
    ///   the byte after it. The full scanner takes the suffix whatever follows it.
    /// - `[-]digits[.digits]e[+-]digits` (an `E` too), alone or followed by `f`: a
    ///   [`RawKind::ScientificNotation`], or a `Float` with the suffix. An exponent with no digit is
    ///   an error in the full scanner, and a `_` or a `-` after the exponent goes on into an
    ///   underscore separator or a date there: both are left to it.
    /// - `[-]digits` and `L` or `l` (not followed by a letter, a digit or `_`): a
    ///   [`RawKind::Long`]; the suffix is the byte after the span. Without the suffix, an integer
    ///   that has `_` separators or ten digits or more is a [`RawKind::IntegerWide`] when it fits
    ///   an `i32` and a `Long` when it fits an `i64`; one that fits neither is an error in the
    ///   full scanner. A decimal with separators is a [`RawKind::DoubleSeparated`].
    /// - `digits-digits-digits`, with a `T` and a time after it or without: a date or a timestamp
    ///   (see `scan_compact_date`).
    ///
    /// A `_` is taken only between two digits, in the integer part or the fraction; the full scanner
    /// takes it anywhere, and every other place is `None` here.
    /// `YYYY-MM-DD` and `YYYY-MM-DDTHH:MM:SSZ`, the usual shapes, checked at fixed places.
    /// Every other date shape is `None` (with `state` untouched) and goes the general way.
    #[inline(always)]
    fn scan_compact_iso_date(&self, state: &mut TokenizerState) -> Option<(RawKind, u32, u32)> {
        let bytes = self.input;
        let start = state.position;
        let d = bytes.get(start..start + 11)?;
        let digit = |i: usize| d[i].is_ascii_digit();
        if !(d[4] == b'-' && d[7] == b'-' && digit(0) & digit(1) & digit(2) & digit(3) & digit(5) & digit(6) & digit(8) & digit(9)) {
            return None;
        }
        let (kind, length) = if d[10] == b'T' {
            let t = bytes.get(start + 11..start + 20)?;
            let digit = |i: usize| t[i].is_ascii_digit();
            if !(t[2] == b':' && t[5] == b':' && t[8] == b'Z' && digit(0) & digit(1) & digit(3) & digit(4) & digit(6) & digit(7)) {
                return None;
            }
            (RawKind::Timestamp, 20)
        } else if d[10].is_ascii_digit() {
            return None;
        } else {
            (RawKind::Date, 10)
        };
        state.position = start + length;
        state.column  += length;
        Some((kind, start as u32, (start + length) as u32))
    }

    #[inline(never)]
    fn scan_compact_number_forms(&self, state: &mut TokenizerState) -> Option<(RawKind, u32, u32)> {
        let bytes = self.input;
        let len   = bytes.len();
        let start = state.position;
        if bytes[start] == b'0' {
            match bytes.get(start + 1) {
                Some(b'x') | Some(b'X') => return self.scan_compact_radix(state, 16),
                Some(b'b') | Some(b'B') => return self.scan_compact_radix(state, 2),
                _ => {}
            }
        }
        let negative = bytes[start] == b'-';
        let (mut pos, mut underscore) = digit_run(bytes, start + negative as usize)?;
        if !negative && bytes.get(pos) == Some(&b'-') {
            if underscore { return None; }
            return self.scan_compact_date(state, pos);
        }
        if bytes.get(pos) == Some(&b'_') { return None; }
        let mut has_dot = false;
        if pos + 1 < len && bytes[pos] == b'.' && DIGIT[bytes[pos + 1] as usize] {
            let (p, fraction_underscore) = digit_run(bytes, pos + 1)?;
            pos = p;
            underscore |= fraction_underscore;
            has_dot = true;
            // a `_` or a `-` after the fraction goes on in the full scanner: into a separator, or
            // into the first dash of a date
            if bytes.get(pos) == Some(&b'_') || (!negative && bytes.get(pos) == Some(&b'-')) { return None; }
        }
        let mut exponent = false;
        if pos < len && (bytes[pos] == b'e' || bytes[pos] == b'E') {
            let mut p = pos + 1;
            if p < len && (bytes[p] == b'+' || bytes[p] == b'-') { p += 1; }
            let exponent_digits = p;
            while p < len && DIGIT[bytes[p] as usize] { p += 1; }
            if p == exponent_digits { return None; }
            if p < len && (bytes[p] == b'_' || bytes[p] == b'-') { return None; }
            pos = p;
            exponent = true;
        }
        let kind = match bytes.get(pos) {
            Some(b'f') | Some(b'F') => {
                state.position = pos + 1;
                state.column  += pos + 1 - start;
                return Some((RawKind::Float, start as u32, pos as u32));
            }
            _ if exponent => RawKind::ScientificNotation,
            Some(b'L') | Some(b'l') if !has_dot && !self.is_ident_cont_at(pos + 1) => {
                self.parse_decimal_span::<i64>(start, pos)?;
                state.position = pos + 1;
                state.column  += pos + 1 - start;
                return Some((RawKind::Long, start as u32, pos as u32));
            }
            _ if has_dot => {
                if !underscore { return None; }
                RawKind::DoubleSeparated
            }
            _ => {
                if !underscore && pos - (start + negative as usize) <= 9 { return None; }
                if self.parse_decimal_span::<i32>(start, pos).is_some() {
                    RawKind::IntegerWide
                } else {
                    self.parse_decimal_span::<i64>(start, pos)?;
                    RawKind::Long
                }
            }
        };
        state.position = pos;
        state.column  += pos - start;
        Some((kind, start as u32, pos as u32))
    }

    /// The decimal number `start..end` without its `_`, parsed as a `T`; `None` when it does not
    /// parse (the full scanner then reports an invalid number).
    fn parse_decimal_span<T: std::str::FromStr>(&self, start: usize, end: usize) -> Option<T> {
        let text = self.slice_at(start, end - start);
        if text.contains('_') { text.replace('_', "").parse().ok() } else { text.parse().ok() }
    }

    /// `0x` or `0b` (`radix` 16 or 2) at `state.position`: the digits, `_` anywhere among them, and
    /// an `L` or `l` that no identifier character follows. `None` (with `state` untouched) when the
    /// digits do not make a value that fits an `i64`, which includes none at all: the full scanner
    /// reports those. The span is the digits after the prefix, `_` included, without the suffix;
    /// `to_tokens` strips the `_` and gives an `Integer` when the value fits an `i32` (and there is
    /// no suffix) and a `Long` otherwise, as `scan_hex_literal` and `scan_binary_literal` do.
    #[inline(never)]
    fn scan_compact_radix(&self, state: &mut TokenizerState, radix: u32) -> Option<(RawKind, u32, u32)> {
        let bytes  = self.input;
        let start  = state.position;
        let digits = start + 2;
        let mut pos = digits;
        pos += table_run(if radix == 16 { &HEX_RUN } else { &BIN_RUN }, bytes, pos);
        let long = matches!(bytes.get(pos), Some(b'L' | b'l')) && !self.is_ident_cont_at(pos + 1);
        // Up to 15 hex digits or 63 binary ones always fit an `i64` (a `_` only makes the number
        // shorter), as long as the run does not start with a `_` (it could be all `_`: no digits).
        // Everything else gets the exact check.
        let run = pos - digits;
        let fits_for_sure = run != 0 && bytes[digits] != b'_' && run <= if radix == 16 { 15 } else { 63 };
        if !fits_for_sure {
            let text = self.slice_at(digits, run);
            let valid = if text.contains('_') {
                i64::from_str_radix(&text.replace('_', ""), radix)
            } else {
                i64::from_str_radix(text, radix)
            };
            valid.ok()?;
        }
        let kind = match (radix, long) {
            (16, false) => RawKind::HexInteger,
            (16, true)  => RawKind::HexLong,
            (_, false)  => RawKind::BinaryInteger,
            (_, true)   => RawKind::BinaryLong,
        };
        let end = pos + long as usize;
        state.position = end;
        state.column  += end - start;
        Some((kind, digits as u32, pos as u32))
    }

    /// A prefixed constructor (`b:(`, `t:(` or `r:(`) at `state.position`: the token is the two
    /// bytes `b:`, `t:` or `r:` (the `(` is the next token), and the scanner records it in
    /// `prefixed_constructors_found` exactly as `scan_prefixed_constructor` does, because the
    /// metadata counts them.
    #[inline(never)]
    fn scan_compact_constructor(&mut self, state: &mut TokenizerState) -> (RawKind, u32, u32) {
        let start  = state.position;
        let prefix = self.input[start] as char;
        let (kind, constructor_type) = match prefix {
            'b' => (RawKind::BlobConstructor,  "BLOB_CONSTRUCTOR"),
            't' => (RawKind::TupleConstructor, "TUPLE_CONSTRUCTOR"),
            _   => (RawKind::RegexConstructor, "REGEX_CONSTRUCTOR"),
        };
        self.prefixed_constructors_found.push(PrefixedConstructorInfo {
            constructor_type: constructor_type.to_string(),
            prefix:           prefix.to_string(),
            line:             state.line,
            column:           state.column,
            section:          self.current_section,
        });
        state.position += 2;
        state.column   += 2;
        (kind, start as u32, (start + 2) as u32)
    }

    /// A section header (`@DATA`, `@quickfuncs`, ...) at `state.position`, when
    /// `try_scan_section_keyword` finds one; `false` (with `state` untouched) when it does not. The
    /// token is a [`RawKind::Section`] whose `section` is the section it opens, which is what
    /// `to_tokens` builds the token type from, and the scanner moves `current_section` as it does
    /// for a stored token.
    #[inline(never)]
    fn scan_compact_section(
        &mut self,
        state: &mut TokenizerState,
        sections_seen: &mut Vec<String>,
        line: usize,
        column: usize,
    ) -> bool {
        let start = state.position;
        let Some(token) = self.try_scan_section_keyword(state) else { return false; };
        self.update_section_context(&token);
        if let Some(name) = token.token_type.get_section_context() { log_section(sections_seen, name); }
        self.raw_pool.push(RawToken {
            kind: RawKind::Section, section: token.section,
            start: start as u32, end: state.position as u32,
            line: line as u32, column: column as u32,
        });
        true
    }

    /// `digits-digits-digits` (the first group ended at `first_dash`, and the number does not start
    /// with a `-`), alone or followed by `T`, a time and an optional zone: a [`RawKind::Date`] or a
    /// [`RawKind::Timestamp`]. The full scanner's loop is looser than these shapes (a dot or a
    /// colon where it likes, a zone with no colon, a second `T`, `Z` or sign after a zone); every
    /// shape it would read differently from the plain one, or past it, is `None` here.
    ///
    /// The time is `T digits : digits : digits`, then `.digits`, then `Z` or a zone
    /// `+|- digits : digits`. After the seconds a `T` or a `.` goes on in the full scanner; after a
    /// zone a `:`, a sign, a `T`, a `.` or a `Z` do. Any other byte ends the token.
    #[inline(never)]
    fn scan_compact_date(&self, state: &mut TokenizerState, first_dash: usize) -> Option<(RawKind, u32, u32)> {
        let bytes = self.input;
        let start = state.position;
        let mut pos = digits_from(bytes, first_dash + 1)?;
        if bytes.get(pos) != Some(&b'-') { return None; }
        pos = digits_from(bytes, pos + 1)?;
        if bytes.get(pos) != Some(&b'T') {
            state.position = pos;
            state.column  += pos - start;
            return Some((RawKind::Date, start as u32, pos as u32));
        }
        pos = digits_from(bytes, pos + 1)?;
        if bytes.get(pos) != Some(&b':') { return None; }
        pos = digits_from(bytes, pos + 1)?;
        if bytes.get(pos) != Some(&b':') { return None; }
        pos = digits_from(bytes, pos + 1)?;
        if bytes.get(pos) == Some(&b'.') { pos = digits_from(bytes, pos + 1)?; }
        match bytes.get(pos) {
            Some(b'Z') => pos += 1,
            Some(b'+') | Some(b'-') => {
                pos = digits_from(bytes, pos + 1)?;
                if bytes.get(pos) != Some(&b':') { return None; }
                pos = digits_from(bytes, pos + 1)?;
                if matches!(bytes.get(pos), Some(b':' | b'+' | b'-' | b'T' | b'.' | b'Z')) { return None; }
            }
            Some(b'T') | Some(b'.') => return None,
            _ => {}
        }
        state.position = pos;
        state.column  += pos - start;
        Some((RawKind::Timestamp, start as u32, pos as u32))
    }

    /// `[-]digits` or `[-]digits.digits` with nothing that could continue a number after it.
    #[inline(always)]
    fn scan_compact_number(&self, state: &mut TokenizerState) -> Option<(RawKind, u32, u32)> {
        let bytes = self.input;
        let len   = bytes.len();
        let start = state.position;
        let mut pos = start;
        if bytes[pos] == b'-' { pos += 1; }
        let digits_start = pos;
        pos = digits_end(bytes, pos);
        let int_digits = pos - digits_start;
        if int_digits == 0 { return None; }

        let mut kind = RawKind::Integer;
        if pos + 1 < len && bytes[pos] == b'.' && DIGIT[bytes[pos + 1] as usize] {
            pos = digits_end(bytes, pos + 1);
            kind = RawKind::Double;
        } else if int_digits > 9 {
            // Might not fit an i32: the full scanner decides between Integer, Long and an error.
            return None;
        }
        // `2.5f`: the suffix ends the number whatever follows it, as in the full scanner.
        if pos < len && (bytes[pos] == b'f' || bytes[pos] == b'F') {
            state.position = pos + 1;
            state.column  += pos + 1 - start;
            return Some((RawKind::Float, start as u32, pos as u32));
        }
        if pos < len && NUMBER_CONTINUES[bytes[pos] as usize] { return None; }

        state.position = pos;
        state.column  += pos - start;
        Some((kind, start as u32, pos as u32))
    }
}

#[cfg(test)]
mod compact_keyword_tests {
    use super::*;

    fn expected(word: &str) -> RawKind {
        match keyword_token(word) {
            None                         => RawKind::Identifier,
            Some(TokenType::Bool(true))  => RawKind::BoolTrue,
            Some(TokenType::Bool(false)) => RawKind::BoolFalse,
            Some(_)                      => RawKind::Keyword,
        }
    }

    #[test]
    fn compact_keyword_kind_agrees_with_keyword_token() {
        let words = [
            "if", "or", "and", "not", "int", "hex", "chk", "let", "mut", "any", "true", "null",
            "else", "elif", "then", "enum", "date", "bool", "blob", "miss", "from", "long",
            "false", "float", "tuple", "regex", "array", "const", "string", "double", "object",
            "return", "global", "verify", "timestamp", "from_cloud",
        ];
        for w in words {
            assert_eq!(keyword_kind(w.as_bytes()), expected(w), "{}", w);
            // every one-byte edit, one byte too short, one byte too long
            let b = w.as_bytes();
            for i in 0..b.len() {
                for c in [b'a', b'z', b'_', b'0', b'A', b'x'] {
                    let mut e = b.to_vec();
                    e[i] = c;
                    let e = String::from_utf8(e).unwrap();
                    assert_eq!(keyword_kind(e.as_bytes()), expected(&e), "{}", e);
                }
                let mut shorter = b.to_vec();
                shorter.remove(i);
                let shorter = String::from_utf8(shorter).unwrap();
                assert_eq!(keyword_kind(shorter.as_bytes()), expected(&shorter), "{}", shorter);
            }
            let longer = format!("{}x", w);
            assert_eq!(keyword_kind(longer.as_bytes()), expected(&longer), "{}", longer);
        }
        // every word of up to three bytes over a small alphabet that contains all the keyword letters
        let alphabet = b"abcdefghilmnoqrstuvxyz_0";
        let mut buf = Vec::new();
        fn walk(buf: &mut Vec<u8>, alphabet: &[u8], depth: usize) {
            if !buf.is_empty() {
                let w = std::str::from_utf8(buf).unwrap();
                assert_eq!(keyword_kind(buf), expected(w), "{}", w);
            }
            if depth == 0 { return; }
            for &c in alphabet {
                buf.push(c);
                walk(buf, alphabet, depth - 1);
                buf.pop();
            }
        }
        walk(&mut buf, alphabet, 3);
    }
}

#[cfg(test)]
mod decimal_fast_path_tests {
    use super::parse_plain_decimal;

    /// The fast path must return exactly what `str::parse::<f64>` returns, bit for bit, whenever it
    /// returns anything at all.
    fn check(text: &str) {
        if let Some(fast) = parse_plain_decimal(text) {
            let std: f64 = text.parse().expect(text);
            assert_eq!(fast.to_bits(), std.to_bits(), "{}", text);
        }
    }

    #[test]
    fn matches_the_standard_parser_on_boundaries() {
        for text in [
            "0.0", "-0.0", "0.5", "1.5", "-1.5", "3.14", "007.5", "9007199254740992.0",
            "9007199254740993.0", "900719925474099.2", "0.1", "0.2", "0.3", "1.0000000000000000000001",
            "0.0000000000000000000001", "0.00000000000000000000001", "123456789012345678.9",
            "12345678901234567890.1", "4.35", "4.349999999999999", "0.30000000000000004",
            "1.7976931348623157", "2.2250738585072014", "100000000000000000000.5",
        ] {
            check(text);
        }
        assert!(parse_plain_decimal("1.5e3").is_none());
        assert!(parse_plain_decimal("1_000.5").is_none());
        assert!(parse_plain_decimal("1.2.3").is_none());
        assert!(parse_plain_decimal("").is_none());
        assert!(parse_plain_decimal("-").is_none());
        assert!(parse_plain_decimal("9007199254740993.0").is_none());
    }

    #[test]
    fn matches_the_standard_parser_on_two_million_generated_decimals() {
        let mut x: u64 = 0x2545F4914F6CDD1D;
        let mut next = || { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x };
        for _ in 0..2_000_000 {
            let int_digits  = 1 + (next() % 9) as usize;
            let frac_digits = 1 + (next() % 24) as usize;
            let mut text = String::new();
            if next() % 5 == 0 { text.push('-'); }
            for i in 0..int_digits {
                let d = if i == 0 && int_digits > 1 { 1 + next() % 9 } else { next() % 10 };
                text.push((b'0' + d as u8) as char);
            }
            text.push('.');
            for _ in 0..frac_digits { text.push((b'0' + (next() % 10) as u8) as char); }
            check(&text);
        }
    }
}

#[cfg(test)]
mod ident_run_tests {
    use super::*;

    /// What `ident_run` replaced: one byte at a time against the `IDENT_CONT` table.
    fn by_table(bytes: &[u8], from: usize) -> usize {
        let mut pos = from;
        while pos < bytes.len() && IDENT_CONT[bytes[pos] as usize] { pos += 1; }
        pos - from
    }

    #[test]
    fn every_byte_value_ends_a_run_at_every_place_in_a_chunk() {
        for byte in 0..=255u8 {
            for place in 0..20 {
                for fill in [b'a', b'Z', b'0', b'9', b'_'] {
                    let mut buf = vec![fill; 24];
                    buf[place] = byte;
                    for from in 0..=place.min(9) {
                        assert_eq!(ident_run(&buf, from), by_table(&buf, from),
                            "byte {byte:#04x} at {place}, from {from}, fill {fill:#04x}");
                    }
                }
            }
        }
    }

    #[test]
    fn runs_of_every_length_before_every_byte_value_and_before_the_end() {
        for len in 0..=40usize {
            let word: Vec<u8> = (0..len).map(|i| b"aZ_09bY"[i % 7]).collect();
            // at the end of the input
            assert_eq!(ident_run(&word, 0), len, "length {len} at the end");
            // before every byte value
            for byte in 0..=255u8 {
                let mut buf = word.clone();
                buf.push(byte);
                buf.extend_from_slice(b"abc");
                assert_eq!(ident_run(&buf, 0), by_table(&buf, 0), "length {len}, then {byte:#04x}");
            }
        }
    }

    #[test]
    fn the_empty_and_the_short_input() {
        assert_eq!(ident_run(b"", 0), 0);
        assert_eq!(ident_run(b"a", 0), 1);
        assert_eq!(ident_run(b"a", 1), 0);
        assert_eq!(ident_run(b"abc-def", 0), 3);
        assert_eq!(ident_run(b"abc def", 4), 3);
    }
}

#[cfg(test)]
mod compact_testing_mode_tests {
    use super::*;

    /// `DebugConfig::is_testing` is `cfg!(test)`, true only while the library's own unit tests run
    /// (an integration test links the library built without it), and it sends `tokenize_compact` to
    /// the full scanner. So this is the one place the route, and the `static_calls` and
    /// `prefixed_constructors` that `to_tokens` hands on, can be checked.
    #[test]
    fn the_compact_route_hands_on_the_full_scanners_static_calls_and_constructors() {
        let settings = OperationalSettings::default();
        let source = "@DATA(\n  a = Enum.getValues(\"Status\")\n  b = Math.sqrt(4)\n  c = t:(2025-01-15)\n)\n";

        let full = Tokenizer::new(source, &settings).tokenize();
        assert!(!full.static_calls.is_empty(), "the source has to have static calls, or this tests nothing");
        assert!(!full.prefixed_constructors.is_empty(), "the source has to have a prefixed constructor");

        let compact = Tokenizer::new(source, &settings).tokenize_compact().to_tokens();
        assert_eq!(compact.tokens, full.tokens);
        assert_eq!(format!("{:?}", compact.static_calls), format!("{:?}", full.static_calls));
        assert_eq!(format!("{:?}", compact.prefixed_constructors), format!("{:?}", full.prefixed_constructors));
        assert_eq!(format!("{:?}", compact.metadata), format!("{:?}", full.metadata));
    }
}


#[cfg(test)]
mod fast_path_tests {
    use super::*;

    #[test]
    fn every_operator_second_byte_is_in_the_table() {
        for c in 0..=255u8 {
            for n in 0..=255u8 {
                if operator_type2(c, n).is_some() || (0..=255u8).any(|t| operator_type3(c, n, t).is_some()) {
                    assert!(OP_SECOND[n as usize], "{:?} then {:?}", c as char, n as char);
                }
            }
        }
    }

    #[test]
    fn digits_end_agrees_with_a_byte_loop() {
        for byte in 0..=255u8 {
            for len in 0..20 {
                let mut s = vec![b'7'; len];
                s.push(byte);
                s.extend_from_slice(b"12345678x");
                let want = s.iter().take_while(|b| b.is_ascii_digit()).count();
                assert_eq!(digits_end(&s, 0), want, "byte {byte:#04x} after {len}");
            }
        }
    }
}
