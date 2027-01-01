// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "Compiler/Core/Tokenizer/compact.rs"
// ============================================================================
//! The lexer's compact output: a kind and a byte span per token, and nothing else.
//!
//! `Tokenizer::tokenize` builds a [`Token`] for every token: a 56-byte value that carries line,
//! column, the parsed number or the text of the word. `Tokenizer::tokenize_compact` builds a
//! [`RawToken`] instead: 20 bytes, `Copy`, holding what kind of token it is, where it sits in the
//! source (`start..end`, in bytes), its line and column, and the section it was found in. The text
//! of an identifier, a string or a comment is not copied, and a number is not parsed: both are read
//! from the span when somebody asks, by [`CompactTokens::to_tokens`].
//!
//! The scanner only emits a [`RawToken`] for the common forms (a symbol, an identifier or keyword,
//! a decimal number, a float with an `f` suffix, a number with an exponent, a date, a timestamp, a
//! string, a backtick string, a `$` string, a `//` or `/* */` comment, an operator, a hex color, a
//! hex or binary number, a long number, a number with separators, a prefixed constructor, a section
//! header). Everything else (raw blocks, anything unterminated, errors) is scanned by the same code `tokenize` uses and stored,
//! as the finished `Token`, behind a [`RawKind::Rich`] entry. So the two paths agree token for token
//! by construction for those, and `tests/lexer_golden.rs` checks that they agree for the rest.

use std::borrow::Cow;

use super::lexer::{
    escape_char, operator_type, parse_plain_decimal, PrefixedConstructorInfo, StaticCallInfo, TokenizationMetadata,
    TokenizationResult,
};
use super::token::{SectionId, Token, TokenType};
use super::token_text::TokenText;

/// What a [`RawToken`] is. One byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum RawKind {
    /// One ASCII character that is not an operator (`( ) , ; . = : < > !` and the like). Span: the character.
    Symbol,
    /// An identifier. Span: the word.
    Identifier,
    /// A reserved word other than `true` and `false`. Span: the word.
    Keyword,
    /// `true`. Span: the word.
    BoolTrue,
    /// `false`. Span: the word.
    BoolFalse,
    /// A decimal integer of at most nine digits, with an optional `-` and nothing after it. Span: the digits.
    Integer,
    /// A decimal number with a fraction, an optional `-` and nothing after it. Span: the number.
    Double,
    /// A `"..."` string without escapes. Span: the text between the quotes.
    String,
    /// A `'...'` string without escapes. Span: the text between the quotes.
    StringSingle,
    /// A decimal integer that is a `Long`: `[-]digits` with an `L` suffix (the suffix is the byte
    /// after the span), or one that does not fit an `i32`. `_` separators may be in the span.
    Long,
    /// A decimal integer that is an `Integer` but that `Integer` cannot hold: it has `_`
    /// separators or ten digits or more. Span: the number, `_` included.
    IntegerWide,
    /// A decimal with `_` separators. Span: the number, `_` included.
    DoubleSeparated,
    /// `0x` and hex digits, `_` among them, no suffix: an `Integer` when it fits an `i32`, a `Long`
    /// otherwise. Span: the digits after the `0x`.
    HexInteger,
    /// `0x`, hex digits and an `L`: a `Long`. Span: the digits (the `L` is the byte after it).
    HexLong,
    /// `0b` and binary digits, `_` among them, no suffix; as for [`RawKind::HexInteger`].
    BinaryInteger,
    /// `0b`, binary digits and an `L`: a `Long`.
    BinaryLong,
    /// `b:` before a `(`. Span: the two bytes. The token carries an empty payload.
    BlobConstructor,
    /// `t:` before a `(`. Span: the two bytes.
    TupleConstructor,
    /// `r:` before a `(`. Span: the two bytes.
    RegexConstructor,
    /// A section header, `@` and its name. Span: the whole header. The `section` of the token is
    /// the section it opens, and says which token type it is.
    Section,
    /// A `$"..."` or `$'...'` string (only in a section that allows one). Span: the raw text
    /// between the quotes; [`CompactTokens::string_value`] builds the text it stands for.
    InterpolatedString,
    /// `digits[.digits]` followed by `f` or `F`, or an exponent number followed by it. Span: the
    /// number, the suffix is the byte after the span (`[-]digits[.digits][e[+-]digits]`).
    Float,
    /// `[-]digits[.digits]e[+-]digits` (or `E`). Span: the whole number.
    ScientificNotation,
    /// `digits-digits-digits`. Span: the whole date.
    Date,
    /// A date followed by `T` and a time (`T digits:digits:digits`, a fraction, a zone). Span: the
    /// whole timestamp.
    Timestamp,
    /// `#` and up to eight hex digits. Span: all of it, the `#` included.
    HexColor,
    /// A `"..."` string with at least one escape. Span: the raw text between the quotes, the
    /// backslashes included; [`CompactTokens::string_value`] builds the text it stands for.
    StringEscaped,
    /// A `'...'` string with at least one escape. Span: as for [`RawKind::StringEscaped`].
    StringSingleEscaped,
    /// A `//` comment. Span: the text after the `//`, up to the end of the line.
    Comment,
    /// A two or three character operator (`->`, `::`, `==`, `+=`, ...). Span: the operator.
    Operator,
    /// A one character arithmetic operator (`+ - * / %`). Span: the character.
    Arith1,
    /// A one character bitwise operator (`^ & |`). Span: the character.
    Bitwise1,
    /// A token the full scanner produced; `start` is its index in the stream's list of those.
    Rich,
    /// End of input.
    Eof,
}

/// A token as the compact scanner reports it. 20 bytes.
#[derive(Debug, Clone, Copy)]
pub struct RawToken {
    pub kind: RawKind,
    /// The section the token was found in.
    pub section: SectionId,
    /// First byte of the span (for [`RawKind::Rich`], the index of the token in the side list).
    pub start: u32,
    /// One past the last byte of the span.
    pub end: u32,
    /// Line of the token's first character, from 1.
    pub line: u32,
    /// Column of the token's first character, from 1.
    pub column: u32,
}

/// What splitting into config and sections needs to know about one token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    Comment,
    OpenParen,
    CloseParen,
    ConfigKeyword,
    SectionKeyword,
    End,
    Other,
}

/// The [`Shape`] of a full token.
pub(crate) fn token_shape(token_type: &TokenType) -> Shape {
    match token_type {
        TokenType::Comment(_) => Shape::Comment,
        TokenType::Symbol('(') => Shape::OpenParen,
        TokenType::Symbol(')') => Shape::CloseParen,
        TokenType::SectionConfig => Shape::ConfigKeyword,
        TokenType::SectionDLM
        | TokenType::SectionEnums
        | TokenType::SectionImports
        | TokenType::SectionQuickFuncs
        | TokenType::SectionData
        | TokenType::SectionSecurity
        | TokenType::SectionRaw
        | TokenType::SectionSchema => Shape::SectionKeyword,
        TokenType::EndOfFile => Shape::End,
        _ => Shape::Other,
    }
}

/// The result of `Tokenizer::tokenize_compact`.
pub struct CompactTokens<'src> {
    /// The tokens, in order, ending with a [`RawKind::Eof`] entry.
    pub tokens: Vec<RawToken>,
    pub metadata: TokenizationMetadata,
    pub prefixed_constructors: Vec<PrefixedConstructorInfo>,
    pub static_calls: Vec<StaticCallInfo>,
    pub(super) rich: Vec<Token>,
    pub(super) input: &'src [u8],
    pub(super) text: Option<&'src str>,
}

impl<'src> CompactTokens<'src> {
    /// The text of `start..end`, or `""` when it is not valid UTF-8 (the same rule the full
    /// scanner uses, see `Tokenizer::slice_at`).
    #[inline]
    pub(super) fn slice(&self, start: usize, end: usize) -> &'src str {
        let end = end.min(self.input.len());
        match self.text {
            Some(text) => text.get(start..end).unwrap_or(""),
            None       => std::str::from_utf8(&self.input[start..end]).unwrap_or(""),
        }
    }

    /// The text of a token of the kinds that have a span of text (identifier, keyword, string,
    /// comment): empty for the others. For [`RawKind::StringEscaped`] and
    /// [`RawKind::StringSingleEscaped`] it is the raw text, escapes unprocessed; see
    /// [`CompactTokens::string_value`] for the text the string stands for.
    pub fn text_of(&self, token: &RawToken) -> &'src str {
        match token.kind {
            RawKind::Rich | RawKind::Eof => "",
            _ => self.slice(token.start as usize, token.end as usize),
        }
    }

    /// The text of a string token with its escapes processed, as `Tokenizer::tokenize` gives it:
    /// borrowed from the source when the string has no escape, built when it has. For any other
    /// kind of token this is [`CompactTokens::text_of`].
    pub fn string_value(&self, token: &RawToken) -> Cow<'src, str> {
        match token.kind {
            RawKind::StringEscaped | RawKind::StringSingleEscaped => {
                Cow::Owned(self.unescape(token.start as usize, token.end as usize))
            }
            RawKind::InterpolatedString => {
                Cow::Owned(self.interpolated_text(token.start as usize, token.end as usize))
            }
            _ => Cow::Borrowed(self.text_of(token)),
        }
    }

    /// The decimal number `start..end` as a `T`; the `_` separators are stripped when parsing the
    /// text as it is fails. A hand-made token that is not a number is `T::default()`.
    fn number<T: std::str::FromStr + Default>(&self, start: usize, end: usize) -> T {
        let text = self.slice(start, end);
        match text.parse() {
            Ok(v)  => v,
            Err(_) => text.replace('_', "").parse().unwrap_or_default(),
        }
    }

    /// The value of a plain decimal literal in `start..end`.
    fn double_value(&self, start: usize, end: usize) -> f64 {
        let text = self.slice(start, end);
        parse_plain_decimal(text).unwrap_or_else(|| text.parse().unwrap_or(0.0))
    }

    /// The token for the radix literal whose digits are `start..end`: a `Long` with the suffix or
    /// when the value does not fit an `i32`, an `Integer` otherwise.
    pub(super) fn radix_token(&self, start: usize, end: usize, radix: u32, long: bool) -> TokenType {
        let value = parse_radix(&self.input[start..end], radix).unwrap_or(0);
        if long || value > i32::MAX as i64 { TokenType::Long(value) } else { TokenType::Integer(value as i32) }
    }

    /// The text of an interpolated string whose raw text is `start..end`, the way
    /// `scan_interpolated_string` builds it: every byte is cast to a `char` (so a byte above 0x7F
    /// becomes the `char` of that value, not part of a UTF-8 sequence), and a backslash and the byte
    /// after it become the one `char` `escape_char` gives.
    fn interpolated_text(&self, start: usize, end: usize) -> String {
        let end = end.min(self.input.len());
        let mut content = String::with_capacity(end.saturating_sub(start));
        let mut pos = start;
        while pos < end {
            let b = self.input[pos];
            if b == b'\\' {
                // The scanner never ends a span right after a backslash; a hand-built token might.
                if pos + 1 >= end { break; }
                content.push(escape_char(self.input[pos + 1] as char));
                pos += 2;
            } else {
                content.push(b as char);
                pos += 1;
            }
        }
        content
    }

    /// Processes the escapes in the source text `start..end`, the way `scan_string_literal` does:
    /// the text between two backslashes is cut from the source (and is `""` when it is not valid
    /// UTF-8, see [`CompactTokens::slice`]), the byte after a backslash is cast to a `char` and
    /// run through `escape_char`.
    fn unescape(&self, start: usize, end: usize) -> String {
        let end = end.min(self.input.len());
        let mut content = String::with_capacity(end.saturating_sub(start));
        let mut pos = start;
        while let Some(offset) = memchr::memchr(b'\\', &self.input[pos..end]) {
            let backslash = pos + offset;
            // The scanner never ends a span right after a backslash; a hand-built token might.
            if backslash + 1 >= end { break; }
            content.push_str(self.slice(pos, backslash));
            content.push(escape_char(self.input[backslash + 1] as char));
            pos = backslash + 2;
        }
        content.push_str(self.slice(pos, end));
        content
    }

    /// Appends the token of `t` to `out`; `rich` yields the stored tokens of the
    /// [`RawKind::Rich`] entries from `t` on.
    #[inline]
    fn push_token(&self, t: &RawToken, rich: &mut std::slice::Iter<'_, Token>, out: &mut Vec<Token>) {
            let (line, column) = (t.line as usize, t.column as usize);
            let (start, end)   = (t.start as usize, t.end as usize);
            // Each arm pushes its own token. One shared push after the match makes every arm build
            // a `TokenType` in a temporary first and copy it into the vector, which is measurably
            // slower once the match has many arms. A macro and not a closure: it has to inline.
            macro_rules! emit {
                ($token_type:expr) => {
                    out.push(Token::new($token_type, line, column, t.section))
                };
            }
            match t.kind {
                RawKind::Symbol       => emit!(TokenType::Symbol(self.input[start] as char)),
                RawKind::Identifier   => emit!(TokenType::Identifier(TokenText::new(self.slice(start, end)))),
                RawKind::Keyword      => emit!(super::lexer::keyword_token(self.slice(start, end))
                    .expect("a Keyword span is a reserved word")),
                RawKind::BoolTrue     => emit!(TokenType::Bool(true)),
                RawKind::BoolFalse    => emit!(TokenType::Bool(false)),
                RawKind::Integer      => emit!(TokenType::Integer(parse_small_integer(&self.input[start..end]))),
                RawKind::Double       => {
                    emit!(TokenType::Double(self.double_value(start, end)))
                }
                RawKind::InterpolatedString => {
                    emit!(TokenType::InterpolatedString(TokenText::from(self.interpolated_text(start, end))))
                }
                RawKind::Float        => emit!(TokenType::Float(self.number(start, end))),
                RawKind::ScientificNotation => emit!(TokenType::ScientificNotation(self.number(start, end))),
                RawKind::Long         => emit!(TokenType::Long(self.number(start, end))),
                RawKind::IntegerWide  => emit!(TokenType::Integer(self.number(start, end))),
                // `parse_plain_decimal` returns the `f64` that `parse` does, so this is the same value
                // without a second caller of it (see the lexer.rs section: a caller moved the full
                // scanner by 2 percent)
                RawKind::DoubleSeparated => emit!(TokenType::Double(self.number(start, end))),
                RawKind::HexInteger    => emit!(self.radix_token(start, end, 16, false)),
                RawKind::HexLong       => emit!(self.radix_token(start, end, 16, true)),
                RawKind::BinaryInteger => emit!(self.radix_token(start, end, 2, false)),
                RawKind::BinaryLong    => emit!(self.radix_token(start, end, 2, true)),
                RawKind::BlobConstructor  => emit!(TokenType::BlobConstructor(String::new())),
                RawKind::TupleConstructor => emit!(TokenType::TupleConstructor(String::new())),
                RawKind::RegexConstructor => emit!(TokenType::RegexConstructor(String::new())),
                RawKind::Section      => emit!(section_token_type(t.section)),
                RawKind::Date         => emit!(TokenType::Date(self.slice(start, end).to_string())),
                RawKind::Timestamp    => emit!(TokenType::Timestamp(self.slice(start, end).to_string())),
                RawKind::HexColor     => emit!(TokenType::HexColor(self.slice(start, end).to_string())),
                RawKind::String       => emit!(TokenType::String(TokenText::new(self.slice(start, end)))),
                RawKind::StringSingle => emit!(TokenType::StringSingle(TokenText::new(self.slice(start, end)))),
                RawKind::StringEscaped       => emit!(TokenType::String(TokenText::from(self.unescape(start, end)))),
                RawKind::StringSingleEscaped => emit!(TokenType::StringSingle(TokenText::from(self.unescape(start, end)))),
                RawKind::Comment      => emit!(TokenType::Comment(TokenText::new(self.slice(start, end)))),
                RawKind::Operator     => emit!(operator_type(&self.input[start..end])
                    .expect("an Operator span is a two or three character operator")),
                RawKind::Arith1       => emit!(TokenType::ArithmeticOp(match self.input[start] {
                    b'+' => "+", b'-' => "-", b'*' => "*", b'/' => "/", _ => "%",
                })),
                RawKind::Bitwise1     => emit!(TokenType::BitwiseOp(match self.input[start] {
                    b'^' => "^", b'&' => "&", _ => "|",
                })),
                RawKind::Rich => out.push(rich.next().expect("one stored token per Rich entry").clone()),
                RawKind::Eof  => emit!(TokenType::EndOfFile),
            }
    }

    /// One [`Shape`] per entry, for splitting into sections without building tokens.
    pub(crate) fn shapes(&self) -> Vec<Shape> {
        let mut rich = self.rich.iter();
        self.tokens
            .iter()
            .map(|t| match t.kind {
                RawKind::Comment => Shape::Comment,
                RawKind::Symbol => match self.input[t.start as usize] {
                    b'(' => Shape::OpenParen,
                    b')' => Shape::CloseParen,
                    _ => Shape::Other,
                },
                RawKind::Section => token_shape(&section_token_type(t.section)),
                RawKind::Eof => Shape::End,
                RawKind::Rich => token_shape(&rich.next().expect("one stored token per Rich entry").token_type),
                _ => Shape::Other,
            })
            .collect()
    }

    /// Appends the token of entry `index` to `out`, exactly as [`Self::to_tokens`] builds it.
    pub(crate) fn push_entry(&self, index: usize, out: &mut Vec<Token>) {
        let t = &self.tokens[index];
        // The `start` of a `Rich` entry is the index of its stored token.
        let mut rich = match t.kind {
            RawKind::Rich => self.rich[t.start as usize..].iter(),
            _ => self.rich[..0].iter(),
        };
        self.push_token(t, &mut rich, out);
    }

    /// The value of the entry at `index` when it is a `Long`, else 0.
    pub(super) fn long_at(&self, index: usize) -> i64 {
        let t = &self.tokens[index];
        let (start, end) = (t.start as usize, t.end as usize);
        let token_type = match t.kind {
            RawKind::Long => return self.number(start, end),
            RawKind::HexInteger => self.radix_token(start, end, 16, false),
            RawKind::HexLong => self.radix_token(start, end, 16, true),
            RawKind::BinaryInteger => self.radix_token(start, end, 2, false),
            RawKind::BinaryLong => self.radix_token(start, end, 2, true),
            RawKind::Rich => return match self.rich[start].token_type {
                TokenType::Long(value) => value,
                _ => 0,
            },
            _ => return 0,
        };
        match token_type {
            TokenType::Long(value) => value,
            _ => 0,
        }
    }

    /// The value of the entry at `index` when it is a `Float`, else 0.
    pub(super) fn float_at(&self, index: usize) -> f32 {
        let t = &self.tokens[index];
        match t.kind {
            RawKind::Float => self.number(t.start as usize, t.end as usize),
            RawKind::Rich => match self.rich[t.start as usize].token_type {
                TokenType::Float(value) => value,
                _ => 0.0,
            },
            _ => 0.0,
        }
    }

    /// The value of the entry at `index` when it is a `Double` or in scientific notation.
    pub(super) fn double_at(&self, index: usize) -> f64 {
        let t = &self.tokens[index];
        let (start, end) = (t.start as usize, t.end as usize);
        match t.kind {
            RawKind::Double => self.double_value(start, end),
            RawKind::DoubleSeparated | RawKind::ScientificNotation => self.number(start, end),
            RawKind::Rich => match self.rich[start].token_type {
                TokenType::Double(value) | TokenType::ScientificNotation(value) => value,
                _ => 0.0,
            },
            _ => 0.0,
        }
    }

    /// The value of the entry at `index` when it is an `Integer`, else 0.
    pub(super) fn integer_at(&self, index: usize) -> i32 {
        let t = &self.tokens[index];
        let (start, end) = (t.start as usize, t.end as usize);
        let token_type = match t.kind {
            RawKind::Integer => return parse_small_integer(&self.input[start..end]),
            RawKind::IntegerWide => return self.number(start, end),
            RawKind::HexInteger => self.radix_token(start, end, 16, false),
            RawKind::BinaryInteger => self.radix_token(start, end, 2, false),
            RawKind::Rich => return match self.rich[start].token_type {
                TokenType::Integer(value) => value,
                _ => 0,
            },
            _ => return 0,
        };
        match token_type {
            TokenType::Integer(value) => value,
            _ => 0,
        }
    }

    /// Builds the ordinary token stream: what `Tokenizer::tokenize` returns for the same input.
    pub fn to_tokens(self) -> TokenizationResult {
        let mut out: Vec<Token> = Vec::with_capacity(self.tokens.len());
        let mut rich = self.rich.iter();
        for t in &self.tokens {
            self.push_token(t, &mut rich, &mut out);
        }
        TokenizationResult {
            tokens: out,
            metadata: self.metadata,
            prefixed_constructors: self.prefixed_constructors,
            static_calls: self.static_calls,
        }
    }

    /// Wraps a finished stream as a compact one: every token is a [`RawKind::Rich`] entry. Used when
    /// the lexer is in a mode the compact scanner does not handle (testing analysis, token gating by
    /// language version).
    pub(super) fn from_result(result: TokenizationResult, input: &'src [u8], text: Option<&'src str>) -> Self {
        let tokens = result
            .tokens
            .iter()
            .enumerate()
            .map(|(i, t)| RawToken {
                kind: RawKind::Rich,
                section: t.section,
                start: i as u32,
                end: i as u32,
                line: t.line as u32,
                column: t.column as u32,
            })
            .collect();
        CompactTokens {
            tokens,
            metadata: result.metadata,
            prefixed_constructors: result.prefixed_constructors,
            static_calls: result.static_calls,
            rich: result.tokens,
            input,
            text,
        }
    }
}

/// `[-]digits` of at most nine digits, which always fits an `i32` (the scanner only emits those).
#[inline]
fn parse_small_integer(digits: &[u8]) -> i32 {
    let (negative, digits) = match digits.first() {
        Some(b'-') => (true, &digits[1..]),
        _ => (false, digits),
    };
    let mut value: i32 = 0;
    for &d in digits {
        value = value * 10 + (d - b'0') as i32;
    }
    if negative { -value } else { value }
}

/// The token type of a section header that opens `section`: the inverse of what
/// `try_scan_section_keyword` does with the name. A token whose `section` is `None` is not a
/// header and does not come from the scanner.
/// The value of `digits` (hex digits or binary digits, with `_` among them) in `radix`, or `None`
/// where `i64::from_str_radix` on the text with the `_` taken out is an error: no digit, a byte that
/// is not a digit of the radix, a value that does not fit. A loop and not that call, because the call
/// needs the text copied without its `_` and costs more than the scan that found the digits.
fn parse_radix(digits: &[u8], radix: u32) -> Option<i64> {
    let mut value: i64 = 0;
    let mut seen = false;
    for &byte in digits {
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            b'_'        => continue,
            _           => return None,
        } as u32;
        if digit >= radix { return None; }
        value = value.checked_mul(radix as i64)?.checked_add(digit as i64)?;
        seen = true;
    }
    if seen { Some(value) } else { None }
}

pub(super) fn section_token_type(section: SectionId) -> TokenType {
    match section {
        SectionId::Config     => TokenType::SectionConfig,
        SectionId::Imports    => TokenType::SectionImports,
        SectionId::Dlm        => TokenType::SectionDLM,
        SectionId::Enums      => TokenType::SectionEnums,
        SectionId::QuickFuncs => TokenType::SectionQuickFuncs,
        SectionId::Data       => TokenType::SectionData,
        SectionId::Security   => TokenType::SectionSecurity,
        SectionId::Raw        => TokenType::SectionRaw,
        SectionId::Schema     => TokenType::SectionSchema,
        SectionId::None       => TokenType::Error("not a section header".to_string()),
    }
}
