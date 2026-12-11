// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "benches/support/line_col_model.rs"
// ============================================================================
//! What does tracking line and column cost a lexer? Six ways to do it, on one scanning core.
//!
//! This is a stand-in scanner, not the shipped one: it scans the common plain forms (words,
//! numbers, strings, `//` comments, symbols) and nothing else, so that the only difference between
//! two strategies is how line and column are produced and how big the stored token is. Each
//! strategy is its own never-inlined function, so the compiler lays them out independently and a
//! change to one cannot move another.
//!
//! | Function                  | Token    | Line and column                                              |
//! |---------------------------|----------|--------------------------------------------------------------|
//! | [`inline_20`]             | 20 bytes | tracked in the scan loop and stored in the token             |
//! | [`none_20`]               | 20 bytes | not tracked (the fields are written as 0): the compute cost  |
//! | [`none_12`]               | 12 bytes | not tracked, no table: the ceiling                           |
//! | [`table_in_scan`]         | 12 bytes | newline offsets pushed to a table by the scan loop           |
//! | [`table_pass`]            | 12 bytes | the table built afterwards by one `memchr` pass              |
//! | [`table_all_positions`]   | 12 bytes | `table_in_scan`, then a position for every token             |
//!
//! `none_*` produce no usable positions; they exist to show what the other strategies pay for.
//! `table_all_positions` is what turning every token back into a rich token costs: a position per
//! token, found with a cursor that only moves forward.
//!
//! `tests/lexer_logos_parity.rs` checks that every strategy finds the same tokens and that the
//! positions the table gives equal the ones tracked in the loop and a plain count of the bytes.

#![allow(dead_code)]

use std::hint::black_box;

/// A token with its position stored in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Tok20 {
    pub kind: u8,
    pub section: u8,
    pub start: u32,
    pub end: u32,
    pub line: u32,
    pub col: u32,
}

/// A token that is only a kind and a span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Tok12 {
    pub kind: u8,
    pub section: u8,
    pub start: u32,
    pub end: u32,
}

const WS: u8 = 1;
const ID: u8 = 2;
const DG: u8 = 3;

const fn class_table() -> [u8; 256] {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let b = i as u8;
        t[i] = if b == b' ' || b == b'\t' || b == b'\r' || b == b'\n' {
            WS
        } else if b.is_ascii_alphabetic() || b == b'_' {
            ID
        } else if b.is_ascii_digit() {
            DG
        } else {
            0
        };
        i += 1;
    }
    t
}

const fn continue_table() -> [bool; 256] {
    let mut t = [false; 256];
    let mut i = 0;
    while i < 256 {
        let b = i as u8;
        t[i] = b.is_ascii_alphanumeric() || b == b'_';
        i += 1;
    }
    t
}

const CLASS: [u8; 256] = class_table();
const CONTINUE: [bool; 256] = continue_table();

pub const K_IDENT: u8 = 1;
pub const K_KEYWORD: u8 = 2;
pub const K_NUMBER: u8 = 3;
pub const K_STRING: u8 = 4;
pub const K_COMMENT: u8 = 5;
pub const K_SYMBOL: u8 = 6;

#[inline(always)]
fn is_keyword(word: &[u8]) -> bool {
    match word.len() {
        2 => matches!(word, b"if" | b"or"),
        3 => matches!(word, b"and" | b"not" | b"int" | b"hex" | b"chk" | b"let" | b"mut" | b"any"),
        4 => matches!(
            word,
            b"true" | b"null" | b"else" | b"elif" | b"then" | b"enum" | b"date" | b"bool" | b"blob"
                | b"miss" | b"from" | b"long"
        ),
        5 => matches!(word, b"false" | b"float" | b"tuple" | b"regex" | b"array" | b"const"),
        6 => matches!(word, b"string" | b"double" | b"object" | b"return" | b"global" | b"verify"),
        9 => word == b"timestamp",
        10 => word == b"from_cloud",
        _ => false,
    }
}

/// Where tokens go. One implementation per token size.
pub trait Sink {
    fn with_capacity(n: usize) -> Self;
    fn put(&mut self, kind: u8, start: u32, end: u32, line: u32, col: u32);
    fn count(&self) -> usize;
    fn start_at(&self, i: usize) -> u32;
}

impl Sink for Vec<Tok20> {
    fn with_capacity(n: usize) -> Self {
        Vec::with_capacity(n)
    }
    #[inline(always)]
    fn put(&mut self, kind: u8, start: u32, end: u32, line: u32, col: u32) {
        self.push(Tok20 { kind, section: 0, start, end, line, col });
    }
    fn count(&self) -> usize {
        self.len()
    }
    fn start_at(&self, i: usize) -> u32 {
        self[i].start
    }
}

impl Sink for Vec<Tok12> {
    fn with_capacity(n: usize) -> Self {
        Vec::with_capacity(n)
    }
    #[inline(always)]
    fn put(&mut self, kind: u8, start: u32, end: u32, _line: u32, _col: u32) {
        self.push(Tok12 { kind, section: 0, start, end });
    }
    fn count(&self) -> usize {
        self.len()
    }
    fn start_at(&self, i: usize) -> u32 {
        self[i].start
    }
}

/// The scanning core. `TRACK` tracks line and column in the loop and hands them to the token;
/// `TABLE` pushes the offset after every newline the scan steps over into `table`.
#[inline(always)]
fn scan<S: Sink, const TRACK: bool, const TABLE: bool>(input: &[u8], out: &mut S, table: &mut Vec<u32>) {
    let n = input.len();
    let mut pos = 0usize;
    let mut line = 1u32;
    let mut line_start = 0usize;
    loop {
        while pos < n {
            let b = input[pos];
            if CLASS[b as usize] != WS {
                break;
            }
            if b == b'\n' {
                if TRACK {
                    line += 1;
                    line_start = pos + 1;
                }
                if TABLE {
                    table.push((pos + 1) as u32);
                }
            }
            pos += 1;
        }
        if pos >= n {
            break;
        }
        let b = input[pos];
        let start = pos;
        let ln = if TRACK { line } else { 0 };
        let col = if TRACK { (start - line_start + 1) as u32 } else { 0 };
        match CLASS[b as usize] {
            ID => {
                pos += 1;
                while pos < n && CONTINUE[input[pos] as usize] {
                    pos += 1;
                }
                let kind = if is_keyword(&input[start..pos]) { K_KEYWORD } else { K_IDENT };
                out.put(kind, start as u32, pos as u32, ln, col);
            }
            DG => {
                pos = scan_number(input, pos);
                out.put(K_NUMBER, start as u32, pos as u32, ln, col);
            }
            _ => {
                if b == b'/' && input.get(pos + 1) == Some(&b'/') {
                    match memchr::memchr(b'\n', &input[pos..]) {
                        Some(i) => {
                            pos += i + 1;
                            if TRACK {
                                line += 1;
                                line_start = pos;
                            }
                            if TABLE {
                                table.push(pos as u32);
                            }
                        }
                        None => pos = n,
                    }
                    out.put(K_COMMENT, start as u32, pos as u32, ln, col);
                } else if b == b'"' || b == b'\'' {
                    // Find the end with `memchr`, as the shipped scanner does, and look for newlines
                    // only when line information is being kept, and only inside the string.
                    pos += 1;
                    let end = match memchr::memchr(b, &input[pos..]) {
                        Some(i) => pos + i,
                        None => n,
                    };
                    if TRACK || TABLE {
                        for i in memchr::memchr_iter(b'\n', &input[pos..end]) {
                            let newline = pos + i;
                            if TRACK {
                                line += 1;
                                line_start = newline + 1;
                            }
                            if TABLE {
                                table.push((newline + 1) as u32);
                            }
                        }
                    }
                    pos = if end < n { end + 1 } else { n };
                    out.put(K_STRING, start as u32, pos as u32, ln, col);
                } else if b == b'-' && pos + 1 < n && CLASS[input[pos + 1] as usize] == DG {
                    pos = scan_number(input, pos + 1);
                    out.put(K_NUMBER, start as u32, pos as u32, ln, col);
                } else {
                    pos += 1;
                    out.put(K_SYMBOL, start as u32, pos as u32, ln, col);
                }
            }
        }
    }
}

#[inline(always)]
fn scan_number(input: &[u8], mut p: usize) -> usize {
    let n = input.len();
    while p < n && (CLASS[input[p] as usize] == DG || input[p] == b'_') {
        p += 1;
    }
    if p + 1 < n && input[p] == b'.' && CLASS[input[p + 1] as usize] == DG {
        p += 1;
        while p < n && CLASS[input[p] as usize] == DG {
            p += 1;
        }
    }
    if p < n && (input[p] == b'e' || input[p] == b'E') {
        let mut q = p + 1;
        if q < n && (input[q] == b'+' || input[q] == b'-') {
            q += 1;
        }
        if q < n && CLASS[input[q] as usize] == DG {
            while q < n && CLASS[input[q] as usize] == DG {
                q += 1;
            }
            p = q;
        }
    }
    p
}

/// Offsets at which a line starts (`0`, then the offset after every `\n`), by one `memchr` pass.
pub fn line_starts_by_memchr(input: &[u8]) -> Vec<u32> {
    let mut starts: Vec<u32> = Vec::with_capacity(input.len() / 30 + 1);
    starts.push(0);
    for i in memchr::memchr_iter(b'\n', input) {
        starts.push((i + 1) as u32);
    }
    starts
}

/// `(line, column)` of a byte offset, both counted from 1, the column in bytes, by binary search.
pub fn position_of(line_starts: &[u32], offset: u32) -> (u32, u32) {
    let line = line_starts.partition_point(|&s| s <= offset);
    (line as u32, offset - line_starts[line - 1] + 1)
}

/// `(line, column)` of every token, found with a cursor that only moves forward.
pub fn positions_for_all<S: Sink>(tokens: &S, line_starts: &[u32]) -> Vec<(u32, u32)> {
    let mut out = Vec::with_capacity(tokens.count());
    let mut li = 0usize;
    for i in 0..tokens.count() {
        let s = tokens.start_at(i);
        while li + 1 < line_starts.len() && line_starts[li + 1] <= s {
            li += 1;
        }
        out.push((li as u32 + 1, s - line_starts[li] + 1));
    }
    out
}

fn capacity(input: &[u8]) -> usize {
    (input.len() / 6).max(256)
}

// ── What the tests look at ───────────────────────────────────────────────────

/// Tokens with their position tracked in the loop.
pub fn tokens_inline(input: &[u8]) -> Vec<Tok20> {
    let mut out: Vec<Tok20> = Sink::with_capacity(capacity(input));
    scan::<_, true, false>(input, &mut out, &mut Vec::new());
    out
}

/// Tokens and the newline table, the table pushed by the scan.
pub fn tokens_with_table(input: &[u8]) -> (Vec<Tok12>, Vec<u32>) {
    let mut out: Vec<Tok12> = Sink::with_capacity(capacity(input));
    let mut table = Vec::with_capacity(input.len() / 30 + 1);
    table.push(0);
    scan::<_, false, true>(input, &mut out, &mut table);
    (out, table)
}

/// Tokens with no position information at all.
pub fn tokens_plain(input: &[u8]) -> Vec<Tok12> {
    let mut out: Vec<Tok12> = Sink::with_capacity(capacity(input));
    scan::<_, false, false>(input, &mut out, &mut Vec::new());
    out
}

/// `(line, column)` of a byte offset by counting the bytes before it. Slow and obviously right.
pub fn position_by_counting(input: &[u8], offset: usize) -> (u32, u32) {
    let before = &input[..offset];
    let line = before.iter().filter(|&&b| b == b'\n').count() as u32 + 1;
    let line_start = before.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    (line, (offset - line_start) as u32 + 1)
}

// ── What the benchmark times: one function per strategy, never inlined ───────

/// 20-byte tokens, line and column tracked in the loop.
#[inline(never)]
pub fn inline_20(input: &[u8]) -> usize {
    let mut out: Vec<Tok20> = Sink::with_capacity(capacity(input));
    scan::<_, true, false>(input, &mut out, &mut Vec::new());
    black_box(&out);
    out.len()
}

/// 20-byte tokens, line and column not tracked.
#[inline(never)]
pub fn none_20(input: &[u8]) -> usize {
    let mut out: Vec<Tok20> = Sink::with_capacity(capacity(input));
    scan::<_, false, false>(input, &mut out, &mut Vec::new());
    black_box(&out);
    out.len()
}

/// 12-byte tokens, no line information at all.
#[inline(never)]
pub fn none_12(input: &[u8]) -> usize {
    let mut out: Vec<Tok12> = Sink::with_capacity(capacity(input));
    scan::<_, false, false>(input, &mut out, &mut Vec::new());
    black_box(&out);
    out.len()
}

/// 12-byte tokens; the scan pushes the offset after every newline into a table.
#[inline(never)]
pub fn table_in_scan(input: &[u8]) -> usize {
    let mut out: Vec<Tok12> = Sink::with_capacity(capacity(input));
    let mut table = Vec::with_capacity(input.len() / 30 + 1);
    table.push(0);
    scan::<_, false, true>(input, &mut out, &mut table);
    black_box(&out);
    black_box(&table);
    out.len() + table.len()
}

/// 12-byte tokens; the table is built afterwards by one `memchr` pass.
#[inline(never)]
pub fn table_pass(input: &[u8]) -> usize {
    let mut out: Vec<Tok12> = Sink::with_capacity(capacity(input));
    scan::<_, false, false>(input, &mut out, &mut Vec::new());
    let table = line_starts_by_memchr(input);
    black_box(&out);
    black_box(&table);
    out.len() + table.len()
}

/// `table_in_scan`, then a `(line, column)` for every token.
#[inline(never)]
pub fn table_all_positions(input: &[u8]) -> usize {
    let mut out: Vec<Tok12> = Sink::with_capacity(capacity(input));
    let mut table = Vec::with_capacity(input.len() / 30 + 1);
    table.push(0);
    scan::<_, false, true>(input, &mut out, &mut table);
    let positions = positions_for_all(&out, &table);
    black_box(&positions);
    positions.len()
}
