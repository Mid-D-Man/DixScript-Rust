// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "Compiler/Core/Tokenizer/token_source.rs"
// ============================================================================
//! How the section parsers read tokens.
//!
//! A parser written against [`TokenSource`] reads either a slice of full [`Token`]s (the public
//! parser constructors and the language server) or a [`CompactSection`], a view of one section of
//! the compact scanner's output that builds no `Token`. A kind is answered from the 20-byte compact
//! entry; a word or a number is read from the source only when a parser asks for it.

use std::borrow::Cow;

use super::compact::{CompactTokens, RawKind};
use super::lexer::operator_type;
use super::token::{SectionId, Token, TokenType};
use crate::Compiler::AST::Position;

/// What a token is, without its value. `Copy`, so a parser can look at it as often as it likes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Symbol(char),
    Identifier,
    Keyword,
    Bool(bool),
    Integer,
    Long,
    Float,
    Double,
    ScientificNotation,
    String,
    StringSingle,
    InterpolatedString,
    HexColor,
    Date,
    Timestamp,
    DoubleColon,
    Arrow,
    SwitchCase,
    ArithmeticOp(&'static str),
    ArithmeticAssignOp(&'static str),
    ComparisonOp(&'static str),
    LogicalOp(&'static str),
    BitwiseOp(&'static str),
    BlobConstructor,
    TupleConstructor,
    RegexConstructor,
    Section(SectionId),
    RawContent,
    Comment,
    Error,
    Eof,
}

impl Kind {
    /// The kind of a full token.
    #[inline]
    pub fn of(token_type: &TokenType) -> Kind {
        match token_type {
            TokenType::Symbol(c) => Kind::Symbol(*c),
            TokenType::Identifier(_) => Kind::Identifier,
            TokenType::Keyword(_) => Kind::Keyword,
            TokenType::Bool(b) => Kind::Bool(*b),
            TokenType::Integer(_) => Kind::Integer,
            TokenType::Long(_) => Kind::Long,
            TokenType::Float(_) => Kind::Float,
            TokenType::Double(_) => Kind::Double,
            TokenType::ScientificNotation(_) => Kind::ScientificNotation,
            TokenType::String(_) => Kind::String,
            TokenType::StringSingle(_) => Kind::StringSingle,
            TokenType::InterpolatedString(_) => Kind::InterpolatedString,
            TokenType::HexColor(_) => Kind::HexColor,
            TokenType::Date(_) => Kind::Date,
            TokenType::Timestamp(_) => Kind::Timestamp,
            TokenType::DoubleColon => Kind::DoubleColon,
            TokenType::Arrow => Kind::Arrow,
            TokenType::SwitchCase => Kind::SwitchCase,
            TokenType::ArithmeticOp(s) => Kind::ArithmeticOp(s),
            TokenType::ArithmeticAssignOp(s) => Kind::ArithmeticAssignOp(s),
            TokenType::ComparisonOp(s) => Kind::ComparisonOp(s),
            TokenType::LogicalOp(s) => Kind::LogicalOp(s),
            TokenType::BitwiseOp(s) => Kind::BitwiseOp(s),
            TokenType::BlobConstructor(_) => Kind::BlobConstructor,
            TokenType::TupleConstructor(_) => Kind::TupleConstructor,
            TokenType::RegexConstructor(_) => Kind::RegexConstructor,
            TokenType::SectionConfig => Kind::Section(SectionId::Config),
            TokenType::SectionImports => Kind::Section(SectionId::Imports),
            TokenType::SectionDLM => Kind::Section(SectionId::Dlm),
            TokenType::SectionEnums => Kind::Section(SectionId::Enums),
            TokenType::SectionQuickFuncs => Kind::Section(SectionId::QuickFuncs),
            TokenType::SectionData => Kind::Section(SectionId::Data),
            TokenType::SectionSecurity => Kind::Section(SectionId::Security),
            TokenType::SectionRaw => Kind::Section(SectionId::Raw),
            TokenType::SectionSchema => Kind::Section(SectionId::Schema),
            TokenType::RawContent { .. } => Kind::RawContent,
            TokenType::Comment(_) => Kind::Comment,
            TokenType::Error(_) => Kind::Error,
            TokenType::EndOfFile => Kind::Eof,
        }
    }
}

impl CompactTokens<'_> {
    /// The kind of the entry at `index`: what [`Kind::of`] says of the token built from it.
    #[inline]
    pub(crate) fn kind_at(&self, index: usize) -> Kind {
        let t = &self.tokens[index];
        let start = t.start as usize;
        match t.kind {
            RawKind::Symbol => Kind::Symbol(self.input[start] as char),
            RawKind::Identifier => Kind::Identifier,
            RawKind::Keyword => Kind::Keyword,
            RawKind::BoolTrue => Kind::Bool(true),
            RawKind::BoolFalse => Kind::Bool(false),
            RawKind::Integer | RawKind::IntegerWide => Kind::Integer,
            RawKind::Double | RawKind::DoubleSeparated => Kind::Double,
            RawKind::String | RawKind::StringEscaped => Kind::String,
            RawKind::StringSingle | RawKind::StringSingleEscaped => Kind::StringSingle,
            RawKind::InterpolatedString => Kind::InterpolatedString,
            RawKind::Long | RawKind::HexLong | RawKind::BinaryLong => Kind::Long,
            // Whether these are an Integer or a Long depends on the value.
            RawKind::HexInteger => Kind::of(&self.radix_token(start, t.end as usize, 16, false)),
            RawKind::BinaryInteger => Kind::of(&self.radix_token(start, t.end as usize, 2, false)),
            RawKind::Float => Kind::Float,
            RawKind::ScientificNotation => Kind::ScientificNotation,
            RawKind::Date => Kind::Date,
            RawKind::Timestamp => Kind::Timestamp,
            RawKind::HexColor => Kind::HexColor,
            RawKind::BlobConstructor => Kind::BlobConstructor,
            RawKind::TupleConstructor => Kind::TupleConstructor,
            RawKind::RegexConstructor => Kind::RegexConstructor,
            RawKind::Section => Kind::Section(t.section),
            RawKind::Comment => Kind::Comment,
            RawKind::Operator => operator_type(&self.input[start..t.end as usize])
                .map_or(Kind::Error, |token_type| Kind::of(&token_type)),
            RawKind::Arith1 => Kind::ArithmeticOp(match self.input[start] {
                b'+' => "+", b'-' => "-", b'*' => "*", b'/' => "/", _ => "%",
            }),
            RawKind::Bitwise1 => Kind::BitwiseOp(match self.input[start] {
                b'^' => "^", b'&' => "&", _ => "|",
            }),
            RawKind::Rich => Kind::of(&self.rich[start].token_type),
            RawKind::Eof => Kind::Eof,
        }
    }
}

/// A run of tokens a section parser can read. Positions are `0..len()`; asking for one outside
/// that range panics.
pub trait TokenSource<'a>: Copy {
    /// How many tokens there are.
    fn len(self) -> usize;
    /// What the token is.
    fn kind(self, at: usize) -> Kind;
    /// Line of the token, from 1.
    fn line(self, at: usize) -> usize;
    /// Column of the token, from 1.
    fn column(self, at: usize) -> usize;
    /// The word of an identifier or a keyword, borrowed; `""` for every other kind.
    fn word(self, at: usize) -> &'a str;
    /// The value of a [`Kind::Integer`] token; 0 for every other kind.
    fn integer(self, at: usize) -> i32;
    /// The text of a string, colour, date or timestamp, escapes resolved; `""` for other kinds.
    fn text(self, at: usize) -> Cow<'a, str>;
    /// The value of a [`Kind::Long`] token; 0 for every other kind.
    fn long(self, at: usize) -> i64;
    /// The value of a [`Kind::Float`] token; 0 for every other kind.
    fn float(self, at: usize) -> f32;
    /// The value of a [`Kind::Double`] or [`Kind::ScientificNotation`] token; else 0.
    fn double(self, at: usize) -> f64;
    /// Tag and byte span of a [`Kind::RawContent`] token.
    fn raw_content(self, at: usize) -> Option<(&'a str, usize, usize)>;
    /// The whole token, for error messages. Builds a `Token` on the compact source.
    fn token(self, at: usize) -> Token;
}

impl<'a> TokenSource<'a> for &'a [Token] {
    #[inline]
    fn len(self) -> usize {
        <[Token]>::len(self)
    }

    #[inline]
    fn kind(self, at: usize) -> Kind {
        Kind::of(&self[at].token_type)
    }

    #[inline]
    fn line(self, at: usize) -> usize {
        self[at].line
    }

    #[inline]
    fn column(self, at: usize) -> usize {
        self[at].column
    }

    #[inline]
    fn word(self, at: usize) -> &'a str {
        word_of(&self[at].token_type)
    }

    #[inline]
    fn integer(self, at: usize) -> i32 {
        match self[at].token_type {
            TokenType::Integer(value) => value,
            _ => 0,
        }
    }

    #[inline]
    fn text(self, at: usize) -> Cow<'a, str> {
        Cow::Borrowed(text_of(&self[at].token_type))
    }

    #[inline]
    fn long(self, at: usize) -> i64 {
        match self[at].token_type {
            TokenType::Long(value) => value,
            _ => 0,
        }
    }

    #[inline]
    fn float(self, at: usize) -> f32 {
        match self[at].token_type {
            TokenType::Float(value) => value,
            _ => 0.0,
        }
    }

    #[inline]
    fn double(self, at: usize) -> f64 {
        match self[at].token_type {
            TokenType::Double(value) | TokenType::ScientificNotation(value) => value,
            _ => 0.0,
        }
    }

    #[inline]
    fn raw_content(self, at: usize) -> Option<(&'a str, usize, usize)> {
        raw_content_of(&self[at].token_type)
    }

    fn token(self, at: usize) -> Token {
        self[at].clone()
    }
}

/// What [`TokenSource::text`] answers for a full token.
#[inline]
fn text_of(token_type: &TokenType) -> &str {
    match token_type {
        TokenType::String(text)
        | TokenType::StringSingle(text)
        | TokenType::InterpolatedString(text) => text.as_str(),
        TokenType::HexColor(text) | TokenType::Date(text) | TokenType::Timestamp(text) => text,
        _ => "",
    }
}

#[inline]
fn raw_content_of(token_type: &TokenType) -> Option<(&str, usize, usize)> {
    match token_type {
        TokenType::RawContent { tag, start, end } => Some((tag, *start, *end)),
        _ => None,
    }
}

#[inline]
fn word_of(token_type: &TokenType) -> &str {
    match token_type {
        TokenType::Identifier(word) => word.as_str(),
        TokenType::Keyword(word) => word,
        _ => "",
    }
}

/// One section of the compact stream, presented exactly as the full path packs it into a vector:
/// an opening parenthesis, the section's entries, a closing parenthesis and an end marker. Comment
/// entries are already left out of `entries`. A parenthesis the source does not have is answered
/// from the position stored here.
#[derive(Clone, Copy)]
pub struct CompactSection<'a> {
    compact: &'a CompactTokens<'a>,
    entries: &'a [u32],
    open: Option<(usize, usize)>,
    close: Option<(usize, usize)>,
    end: (usize, usize),
    section: SectionId,
}

/// What a position of a [`CompactSection`] stands for.
enum Slot {
    Open,
    Entry(usize),
    Close,
    End,
}

impl<'a> CompactSection<'a> {
    /// `entries` are indices into `compact.tokens`. `open` and `close` are the positions of
    /// parentheses to add before and after them.
    pub(crate) fn new(
        compact: &'a CompactTokens<'a>,
        entries: &'a [u32],
        open: Option<(usize, usize)>,
        close: Option<(usize, usize)>,
        section: SectionId,
    ) -> Self {
        // The end marker sits one column after the last token.
        let last = close
            .or_else(|| {
                entries.last().map(|&i| {
                    let t = &compact.tokens[i as usize];
                    (t.line as usize, t.column as usize)
                })
            })
            .or(open);
        let end = last.map_or((1, 1), |(line, column)| (line, column + 1));
        CompactSection { compact, entries, open, close, end, section }
    }

    #[inline]
    fn slot(self, at: usize) -> Slot {
        let mut rest = at;
        if self.open.is_some() {
            if rest == 0 {
                return Slot::Open;
            }
            rest -= 1;
        }
        if let Some(&entry) = self.entries.get(rest) {
            return Slot::Entry(entry as usize);
        }
        if self.close.is_some() && rest == self.entries.len() {
            return Slot::Close;
        }
        assert!(at < TokenSource::len(self), "position {at} is past the section");
        Slot::End
    }

    /// Appends the `Token` at `at` to `out`.
    fn push(self, at: usize, out: &mut Vec<Token>) {
        match self.slot(at) {
            Slot::Entry(index) => self.compact.push_entry(index, out),
            Slot::Open => out.push(self.parenthesis('(', self.open)),
            Slot::Close => out.push(self.parenthesis(')', self.close)),
            Slot::End => out.push(Token::eof(self.end.0, self.end.1)),
        }
    }

    fn parenthesis(self, symbol: char, place: Option<(usize, usize)>) -> Token {
        let (line, column) = place.unwrap_or((1, 1));
        Token::new(TokenType::Symbol(symbol), line, column, self.section)
    }

    /// The section as full tokens, for a parser that does not read compact ones yet.
    pub(crate) fn to_tokens(self) -> Vec<Token> {
        let mut out = Vec::with_capacity(TokenSource::len(self));
        if self.open.is_some() {
            out.push(self.parenthesis('(', self.open));
        }
        for &entry in self.entries {
            self.compact.push_entry(entry as usize, &mut out);
        }
        if self.close.is_some() {
            out.push(self.parenthesis(')', self.close));
        }
        out.push(Token::eof(self.end.0, self.end.1));
        out
    }
}

impl<'a> TokenSource<'a> for CompactSection<'a> {
    #[inline]
    fn len(self) -> usize {
        usize::from(self.open.is_some()) + self.entries.len() + usize::from(self.close.is_some()) + 1
    }

    #[inline]
    fn kind(self, at: usize) -> Kind {
        match self.slot(at) {
            Slot::Open => Kind::Symbol('('),
            Slot::Close => Kind::Symbol(')'),
            Slot::End => Kind::Eof,
            Slot::Entry(index) => self.compact.kind_at(index),
        }
    }

    #[inline]
    fn line(self, at: usize) -> usize {
        match self.slot(at) {
            Slot::Entry(index) => self.compact.tokens[index].line as usize,
            Slot::Open => self.open.map_or(1, |p| p.0),
            Slot::Close => self.close.map_or(1, |p| p.0),
            Slot::End => self.end.0,
        }
    }

    #[inline]
    fn column(self, at: usize) -> usize {
        match self.slot(at) {
            Slot::Entry(index) => self.compact.tokens[index].column as usize,
            Slot::Open => self.open.map_or(1, |p| p.1),
            Slot::Close => self.close.map_or(1, |p| p.1),
            Slot::End => self.end.1,
        }
    }

    #[inline]
    fn word(self, at: usize) -> &'a str {
        let Slot::Entry(index) = self.slot(at) else {
            return "";
        };
        let compact = self.compact;
        let t = &compact.tokens[index];
        match t.kind {
            RawKind::Identifier | RawKind::Keyword => compact.slice(t.start as usize, t.end as usize),
            RawKind::Rich => word_of(&compact.rich[t.start as usize].token_type),
            _ => "",
        }
    }

    #[inline]
    fn integer(self, at: usize) -> i32 {
        match self.slot(at) {
            Slot::Entry(index) => self.compact.integer_at(index),
            _ => 0,
        }
    }

    #[inline]
    fn text(self, at: usize) -> Cow<'a, str> {
        let Slot::Entry(index) = self.slot(at) else {
            return Cow::Borrowed("");
        };
        let compact = self.compact;
        let t = &compact.tokens[index];
        match t.kind {
            RawKind::String
            | RawKind::StringSingle
            | RawKind::StringEscaped
            | RawKind::StringSingleEscaped
            | RawKind::InterpolatedString => compact.string_value(t),
            RawKind::HexColor | RawKind::Date | RawKind::Timestamp => {
                Cow::Borrowed(compact.slice(t.start as usize, t.end as usize))
            }
            RawKind::Rich => Cow::Borrowed(text_of(&compact.rich[t.start as usize].token_type)),
            _ => Cow::Borrowed(""),
        }
    }

    #[inline]
    fn long(self, at: usize) -> i64 {
        match self.slot(at) {
            Slot::Entry(index) => self.compact.long_at(index),
            _ => 0,
        }
    }

    #[inline]
    fn float(self, at: usize) -> f32 {
        match self.slot(at) {
            Slot::Entry(index) => self.compact.float_at(index),
            _ => 0.0,
        }
    }

    #[inline]
    fn double(self, at: usize) -> f64 {
        match self.slot(at) {
            Slot::Entry(index) => self.compact.double_at(index),
            _ => 0.0,
        }
    }

    #[inline]
    fn raw_content(self, at: usize) -> Option<(&'a str, usize, usize)> {
        let Slot::Entry(index) = self.slot(at) else {
            return None;
        };
        let compact = self.compact;
        let t = &compact.tokens[index];
        match t.kind {
            RawKind::Rich => raw_content_of(&compact.rich[t.start as usize].token_type),
            _ => None,
        }
    }

    fn token(self, at: usize) -> Token {
        let mut out = Vec::with_capacity(1);
        self.push(at, &mut out);
        out.swap_remove(0)
    }
}

/// A parser's place in a [`TokenSource`]. The kind of the current token is looked up once, when
/// the cursor moves there, however often the parser then asks for it. `Copy`, so a parser can
/// take the current place with it while it borrows its arena.
#[derive(Clone, Copy)]
pub struct Cursor<S> {
    source: S,
    position: usize,
    len: usize,
    kind: Kind,
}

impl<'a, S: TokenSource<'a>> Cursor<S> {
    pub(crate) fn new(source: S) -> Self {
        let len = source.len();
        let kind = if len > 0 { source.kind(0) } else { Kind::Eof };
        Cursor { source, position: 0, len, kind }
    }

    /// Kind of the current token; `Eof` past the end.
    #[inline]
    pub(crate) fn kind(&self) -> Kind {
        self.kind
    }

    /// Kind of the token at `at`; `Eof` past the end.
    #[inline]
    pub(crate) fn kind_at(&self, at: usize) -> Kind {
        if at < self.len { self.source.kind(at) } else { Kind::Eof }
    }

    #[inline]
    pub(crate) fn position(&self) -> usize {
        self.position
    }

    /// How many tokens the source holds.
    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// Moves to the next token. Past the last one the cursor stays just outside.
    #[inline]
    pub(crate) fn advance(&mut self) {
        if self.position < self.len {
            self.position += 1;
            self.kind = self.kind_at(self.position);
        }
    }

    #[inline]
    pub(crate) fn is_at_end(&self) -> bool {
        self.kind == Kind::Eof
    }

    #[inline]
    fn inside(&self) -> bool {
        self.position < self.len
    }

    /// Line of the current token; 1 past the end.
    #[inline]
    pub(crate) fn line(&self) -> usize {
        if self.inside() { self.source.line(self.position) } else { 1 }
    }

    /// Column of the current token; 1 past the end.
    #[inline]
    pub(crate) fn column(&self) -> usize {
        if self.inside() { self.source.column(self.position) } else { 1 }
    }

    /// Source position of the current token.
    #[inline]
    pub(crate) fn here(&self) -> Position {
        Position::new(self.line(), self.column())
    }

    #[inline]
    pub(crate) fn word(&self) -> &'a str {
        if self.inside() { self.source.word(self.position) } else { "" }
    }

    #[inline]
    pub(crate) fn text(&self) -> Cow<'a, str> {
        if self.inside() { self.source.text(self.position) } else { Cow::Borrowed("") }
    }

    #[inline]
    pub(crate) fn integer(&self) -> i32 {
        if self.inside() { self.source.integer(self.position) } else { 0 }
    }

    #[inline]
    pub(crate) fn long(&self) -> i64 {
        if self.inside() { self.source.long(self.position) } else { 0 }
    }

    #[inline]
    pub(crate) fn float(&self) -> f32 {
        if self.inside() { self.source.float(self.position) } else { 0.0 }
    }

    #[inline]
    pub(crate) fn double(&self) -> f64 {
        if self.inside() { self.source.double(self.position) } else { 0.0 }
    }

    #[inline]
    pub(crate) fn raw_content(&self) -> Option<(&'a str, usize, usize)> {
        if self.inside() { self.source.raw_content(self.position) } else { None }
    }

    /// The current token in full, for an error report.
    pub(crate) fn token(&self) -> Token {
        if self.inside() {
            self.source.token(self.position)
        } else {
            Token::new(TokenType::EndOfFile, 1, 1, SectionId::None)
        }
    }

    /// The tokens on `line`, in order, for rebuilding a source line in an error report.
    pub(crate) fn tokens_on_line(&self, line: usize) -> impl Iterator<Item = Token> + '_ {
        (0..self.len)
            .filter(move |&at| self.source.line(at) == line)
            .map(move |at| self.source.token(at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Compiler::Core::Config::OperationalSettings;
    use crate::Compiler::Core::Tokenizer::Tokenizer;

    /// Every accessor of the compact view must answer what the built token answers.
    #[test]
    fn compact_view_answers_what_the_built_tokens_answer() {
        const INPUTS: &[&str] = &[
            "a = 1, b = -2, c = 1_000, d = 0x1F, e = 0xFFFFFFFFFF, f = 0b101, g = 5L",
            "x = 1.5, y = 2.5f, z = 1e3, w = 3_0.5, k = if and or true false return",
            "s = \"plain\", t = 'single', u = \"esc\\n\", v = $\"i {a}\", h = #FF00FF",
            "d = 2025-01-02, t = 2025-01-02T10:11:12Z, c = b:(1) t:(2) r:(3)",
            "a :: b -> c => d == e != f <= g >= h && i || j + k - l * m / n % o ^ p & q | r",
            "// comment\n/* block */ n = 9999999999, m = 2147483647",
        ];
        for input in INPUTS {
            let settings = OperationalSettings::default();
            let compact = Tokenizer::new(input, &settings).without_testing_mode().tokenize_compact();
            assert!(
                compact.tokens.iter().any(|t| t.kind != RawKind::Rich),
                "{input:?} was not scanned into compact entries"
            );
            let entries: Vec<u32> = (0..compact.tokens.len() as u32).collect();
            let view = CompactSection::new(&compact, &entries, Some((1, 1)), Some((9, 9)), SectionId::Data);
            let built = view.to_tokens();
            let full: &[Token] = &built;
            assert_eq!(TokenSource::len(view), TokenSource::len(full), "{input:?}");
            for at in 0..TokenSource::len(view) {
                let token = &full[at];
                assert_eq!(view.kind(at), full.kind(at), "{input:?} at {at}: {token:?}");
                assert_eq!(view.line(at), full.line(at), "{input:?} at {at}: {token:?}");
                assert_eq!(view.column(at), full.column(at), "{input:?} at {at}: {token:?}");
                assert_eq!(view.word(at), full.word(at), "{input:?} at {at}: {token:?}");
                assert_eq!(view.integer(at), full.integer(at), "{input:?} at {at}: {token:?}");
                assert_eq!(view.long(at), full.long(at), "{input:?} at {at}: {token:?}");
                assert_eq!(view.float(at), full.float(at), "{input:?} at {at}: {token:?}");
                assert_eq!(view.double(at), full.double(at), "{input:?} at {at}: {token:?}");
                assert_eq!(view.text(at), full.text(at), "{input:?} at {at}: {token:?}");
                assert_eq!(view.raw_content(at), full.raw_content(at), "{input:?} at {at}");
                assert_eq!(format!("{:?}", view.token(at)), format!("{token:?}"), "{input:?} at {at}");
            }
        }
    }
}
