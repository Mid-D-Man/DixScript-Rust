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
//! string, a `//` comment, an operator, a hex color). Everything else (sections, hex and binary
//! numbers, long and underscore numbers, the `b:(` constructors, raw blocks, block comments,
//! backtick and `$` strings, errors) is scanned by the same code `tokenize` uses and stored,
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
    fn slice(&self, start: usize, end: usize) -> &'src str {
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
            _ => Cow::Borrowed(self.text_of(token)),
        }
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

    /// Builds the ordinary token stream: what `Tokenizer::tokenize` returns for the same input.
    pub fn to_tokens(self) -> TokenizationResult {
        let mut out: Vec<Token> = Vec::with_capacity(self.tokens.len());
        let mut rich = self.rich.iter();
        for t in &self.tokens {
            let (line, column) = (t.line as usize, t.column as usize);
            let (start, end)   = (t.start as usize, t.end as usize);
            let token_type = match t.kind {
                RawKind::Symbol       => TokenType::Symbol(self.input[start] as char),
                RawKind::Identifier   => TokenType::Identifier(TokenText::new(self.slice(start, end))),
                RawKind::Keyword      => super::lexer::keyword_token(self.slice(start, end))
                    .expect("a Keyword span is a reserved word"),
                RawKind::BoolTrue     => TokenType::Bool(true),
                RawKind::BoolFalse    => TokenType::Bool(false),
                RawKind::Integer      => TokenType::Integer(parse_small_integer(&self.input[start..end])),
                RawKind::Double       => {
                    let text = self.slice(start, end);
                    TokenType::Double(parse_plain_decimal(text).unwrap_or_else(|| text.parse().unwrap_or(0.0)))
                }
                RawKind::Float        => TokenType::Float(self.slice(start, end).parse().unwrap_or(0.0)),
                RawKind::ScientificNotation => {
                    TokenType::ScientificNotation(self.slice(start, end).parse().unwrap_or(0.0))
                }
                RawKind::Date         => TokenType::Date(self.slice(start, end).to_string()),
                RawKind::Timestamp    => TokenType::Timestamp(self.slice(start, end).to_string()),
                RawKind::HexColor     => TokenType::HexColor(self.slice(start, end).to_string()),
                RawKind::String       => TokenType::String(TokenText::new(self.slice(start, end))),
                RawKind::StringSingle => TokenType::StringSingle(TokenText::new(self.slice(start, end))),
                RawKind::StringEscaped       => TokenType::String(TokenText::from(self.unescape(start, end))),
                RawKind::StringSingleEscaped => TokenType::StringSingle(TokenText::from(self.unescape(start, end))),
                RawKind::Comment      => TokenType::Comment(TokenText::new(self.slice(start, end))),
                RawKind::Operator     => operator_type(&self.input[start..end])
                    .expect("an Operator span is a two or three character operator"),
                RawKind::Arith1       => TokenType::ArithmeticOp(match self.input[start] {
                    b'+' => "+", b'-' => "-", b'*' => "*", b'/' => "/", _ => "%",
                }),
                RawKind::Bitwise1     => TokenType::BitwiseOp(match self.input[start] {
                    b'^' => "^", b'&' => "&", _ => "|",
                }),
                RawKind::Rich => {
                    out.push(rich.next().expect("one stored token per Rich entry").clone());
                    continue;
                }
                RawKind::Eof => TokenType::EndOfFile,
            };
            out.push(Token::new(token_type, line, column, t.section));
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
