// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "Compiler/Core/Tokenizer/token_text.rs"
// ============================================================================
//! `TokenText`: the text a token carries (an identifier, a string literal, a comment).
//!
//! It used to be a `String`, and every identifier the lexer found cost an allocation, a copy and,
//! later, a free. `TokenText` behaves like a `String` that is read-only: it derefs to `str`, compares
//! with `str`, `&str` and `String`, prints like a `String` in `Debug` (so the token dumps and hashes
//! that exist do not change), and clones and converts the same way.
//!
//! Two layouts, chosen by the `fast-lexer` feature:
//!
//! - **Default**: a `String` inside. Same cost as before and no `unsafe`.
//! - **`fast-lexer`**: up to 22 bytes of text live inside the value itself (it is 24 bytes either
//!   way), longer text on the heap. 96 percent of the identifiers of the chemistry file are 22 bytes
//!   or shorter, so the lexer allocates for almost none of them, and a clone of a short token is a
//!   24-byte copy. This layout has one `unsafe` block, in [`TokenText::as_str`], whose invariant is
//!   stated there.

use std::borrow::Borrow;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Deref;

/// How many bytes of text the `fast-lexer` layout keeps inside the value.
#[cfg(feature = "fast-lexer")]
pub const INLINE_CAPACITY: usize = 22;

/// The text a token carries; see the module documentation.
#[cfg(not(feature = "fast-lexer"))]
#[derive(Clone)]
pub struct TokenText(String);

/// The text a token carries; see the module documentation.
#[cfg(feature = "fast-lexer")]
#[derive(Clone)]
pub struct TokenText(Repr);

#[cfg(feature = "fast-lexer")]
#[derive(Clone)]
enum Repr {
    /// `buf[..len]` is valid UTF-8: the only way to make this variant is [`TokenText::new`] (and the
    /// conversions that call it), which copy the bytes of a `&str`.
    Inline { len: u8, buf: [u8; INLINE_CAPACITY] },
    Heap(Box<str>),
}

impl TokenText {
    /// Copies `text`.
    #[inline]
    pub fn new(text: &str) -> Self {
        #[cfg(not(feature = "fast-lexer"))]
        {
            TokenText(text.to_owned())
        }
        #[cfg(feature = "fast-lexer")]
        {
            if text.len() <= INLINE_CAPACITY {
                let mut buf = [0u8; INLINE_CAPACITY];
                buf[..text.len()].copy_from_slice(text.as_bytes());
                TokenText(Repr::Inline { len: text.len() as u8, buf })
            } else {
                TokenText(Repr::Heap(Box::from(text)))
            }
        }
    }

    /// The text.
    #[inline]
    pub fn as_str(&self) -> &str {
        #[cfg(not(feature = "fast-lexer"))]
        {
            self.0.as_str()
        }
        #[cfg(feature = "fast-lexer")]
        {
            match &self.0 {
                // SAFETY: `buf[..len]` was copied from a `&str` by `TokenText::new`, the only
                // constructor of `Inline`, and `len <= INLINE_CAPACITY` because `new` takes this
                // branch only for texts that short. Nothing mutates `buf` or `len` afterwards (the
                // type has no `&mut` access to either), so the bytes are still valid UTF-8.
                Repr::Inline { len, buf } => unsafe {
                    std::str::from_utf8_unchecked(buf.get_unchecked(..*len as usize))
                },
                Repr::Heap(text) => text,
            }
        }
    }

    /// The text as an owned `String`.
    #[inline]
    pub fn into_string(self) -> String {
        #[cfg(not(feature = "fast-lexer"))]
        {
            self.0
        }
        #[cfg(feature = "fast-lexer")]
        {
            match self.0 {
                Repr::Heap(text) => text.into_string(),
                Repr::Inline { .. } => self.as_str().to_owned(),
            }
        }
    }

    /// A `String` copy of the text. (Inherent, so it does not go through `Display`.)
    #[inline]
    #[allow(clippy::inherent_to_string_shadow_display)]
    pub fn to_string(&self) -> String {
        self.as_str().to_owned()
    }
}

impl Deref for TokenText {
    type Target = str;
    #[inline]
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for TokenText {
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Borrow<str> for TokenText {
    #[inline]
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl Default for TokenText {
    fn default() -> Self {
        TokenText::new("")
    }
}

impl fmt::Debug for TokenText {
    /// Prints exactly what a `String` of the same text prints, quotes and escapes included.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl fmt::Display for TokenText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.as_str(), f)
    }
}

impl Hash for TokenText {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_str().hash(state)
    }
}

impl PartialEq for TokenText {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}
impl Eq for TokenText {}

impl PartialOrd for TokenText {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for TokenText {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl PartialEq<str> for TokenText {
    #[inline]
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}
impl PartialEq<&str> for TokenText {
    #[inline]
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}
impl PartialEq<String> for TokenText {
    #[inline]
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other.as_str()
    }
}
impl PartialEq<TokenText> for str {
    #[inline]
    fn eq(&self, other: &TokenText) -> bool {
        self == other.as_str()
    }
}
impl PartialEq<TokenText> for &str {
    #[inline]
    fn eq(&self, other: &TokenText) -> bool {
        *self == other.as_str()
    }
}
impl PartialEq<TokenText> for String {
    #[inline]
    fn eq(&self, other: &TokenText) -> bool {
        self.as_str() == other.as_str()
    }
}

impl From<&str> for TokenText {
    #[inline]
    fn from(text: &str) -> Self {
        TokenText::new(text)
    }
}
impl From<&String> for TokenText {
    #[inline]
    fn from(text: &String) -> Self {
        TokenText::new(text)
    }
}
impl From<String> for TokenText {
    #[inline]
    fn from(text: String) -> Self {
        #[cfg(not(feature = "fast-lexer"))]
        {
            TokenText(text)
        }
        #[cfg(feature = "fast-lexer")]
        {
            if text.len() <= INLINE_CAPACITY {
                TokenText::new(&text)
            } else {
                TokenText(Repr::Heap(text.into_boxed_str()))
            }
        }
    }
}
impl From<TokenText> for String {
    #[inline]
    fn from(text: TokenText) -> Self {
        text.into_string()
    }
}

#[cfg(test)]
mod tests {
    use super::TokenText;

    #[test]
    fn behaves_like_the_string_it_replaces() {
        for text in ["", "a", "name", "atomic_number", "twenty_two_bytes_long!!", "a string that is much longer than the inline capacity of twenty-two bytes", "caf\u{e9} \u{20ac} \u{1f600}"] {
            let t = TokenText::new(text);
            assert_eq!(t.as_str(), text);
            assert_eq!(&*t, text);
            assert_eq!(t.len(), text.len());
            assert_eq!(format!("{:?}", t), format!("{:?}", text.to_string()));
            assert_eq!(format!("{}", t), text);
            assert_eq!(t.to_string(), text);
            assert_eq!(t.clone(), t);
            assert!(t == text && t == text.to_string() && text == t);
            assert_eq!(String::from(t.clone()), text);
            assert_eq!(TokenText::from(text.to_string()), t);
            assert_eq!(t.clone().into_string(), text);
        }
    }

    #[test]
    fn different_text_is_not_equal_to_anything() {
        // Same length, different bytes: every comparison must say "not equal".
        let a = TokenText::new("alpha");
        let b = TokenText::new("alphb");
        assert!(a != b);
        assert!(a != "alphb");
        assert!(a != *"alphb");
        assert!(a != String::from("alphb"));
        assert!("alphb" != a);
        assert!(String::from("alphb") != a);
        assert!(a == "alpha" && a == *"alpha" && a == String::from("alpha"));
        assert!(TokenText::new("alpha") != TokenText::new("alpha1"));
    }

    #[test]
    fn the_default_is_the_empty_text() {
        let empty = TokenText::default();
        assert_eq!(empty.as_str(), "");
        assert!(empty.is_empty());
        assert_eq!(empty, TokenText::new(""));
    }

    #[test]
    fn orders_and_hashes_like_str() {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let (a, b) = (TokenText::new("alpha"), TokenText::new("beta"));
        assert!(a < b);
        let hash = |t: &TokenText| { let mut h = DefaultHasher::new(); t.hash(&mut h); h.finish() };
        let hash_str = |s: &str| { let mut h = DefaultHasher::new(); s.hash(&mut h); h.finish() };
        assert_eq!(hash(&a), hash_str("alpha"));
    }

    #[cfg(feature = "fast-lexer")]
    #[test]
    fn short_text_is_inline_and_the_value_is_24_bytes() {
        use super::{Repr, INLINE_CAPACITY};
        assert_eq!(std::mem::size_of::<TokenText>(), 24);
        assert!(matches!(TokenText::new(&"x".repeat(INLINE_CAPACITY)).0, Repr::Inline { .. }));
        assert!(matches!(TokenText::new(&"x".repeat(INLINE_CAPACITY + 1)).0, Repr::Heap(_)));
        // A multi-byte character that straddles the capacity goes to the heap whole.
        let straddle = format!("{}\u{20ac}", "x".repeat(INLINE_CAPACITY - 1));
        assert_eq!(TokenText::new(&straddle).as_str(), straddle);
    }
}
