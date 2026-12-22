// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "platform/x86_64.rs"
// ============================================================================
//! x86_64 SSE2 whitespace-end finder.
//!
//! SSE2 is mandated by both the System V AMD64 ABI and the Windows x64 ABI,
//! so it is unconditionally present on every x86_64 target compiled by Rust.
//! No runtime feature detection is required.
//!
//! ## Algorithm
//!
//! Load 16 bytes at a time.  Compare each lane against all four whitespace
//! characters with `_mm_cmpeq_epi8`, OR the results together so that a lane
//! is 0xFF iff it matches any whitespace byte, then extract a 16-bit mask
//! with `_mm_movemask_epi8`.  A mask of 0xFFFF means all 16 bytes are
//! whitespace; any other mask means the position of the first non-whitespace
//! byte can be found with `trailing_zeros` on the bitwise complement.
//! The final < 16-byte tail is handled by the scalar fallback.

#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

/// SSE2 fast path — 16 bytes per iteration.
///
/// # Safety
/// Caller must ensure SSE2 is available (guaranteed on all x86_64 targets).
/// All loads use `_mm_loadu_si128` (unaligned), so pointer alignment is not
/// required.
#[cfg(target_arch = "x86_64")]
unsafe fn find_whitespace_end_sse2(bytes: &[u8], start: usize) -> usize {
    let len = bytes.len();
    let mut pos = start;

    // Broadcast each whitespace character into a full 128-bit register.
    let v_space = _mm_set1_epi8(b' '  as i8);
    let v_tab   = _mm_set1_epi8(b'\t' as i8);
    let v_cr    = _mm_set1_epi8(b'\r' as i8);
    let v_nl    = _mm_set1_epi8(b'\n' as i8);

    while pos + 16 <= len {
        // Unaligned 16-byte load — safe because pos + 16 <= len.
        let chunk = _mm_loadu_si128(bytes.as_ptr().add(pos) as *const __m128i);

        // Lane == 0xFF iff the byte equals that whitespace character.
        let eq_sp = _mm_cmpeq_epi8(chunk, v_space);
        let eq_tb = _mm_cmpeq_epi8(chunk, v_tab);
        let eq_cr = _mm_cmpeq_epi8(chunk, v_cr);
        let eq_nl = _mm_cmpeq_epi8(chunk, v_nl);

        // Combine: lane is 0xFF iff byte is ANY of the four whitespace chars.
        let is_ws = _mm_or_si128(
            _mm_or_si128(eq_sp, eq_tb),
            _mm_or_si128(eq_cr, eq_nl),
        );

        // _mm_movemask_epi8 extracts the high bit of each byte into a 16-bit
        // integer.  Bit i == 1  ⟺  byte[pos + i] is whitespace.
        let mask = _mm_movemask_epi8(is_ws) as u32;

        if mask != 0xFFFF {
            // At least one non-whitespace byte in this chunk.
            // Invert: 1-bit now means non-whitespace.
            // trailing_zeros gives the index of the first non-whitespace byte.
            let non_ws = (!mask) & 0xFFFF;
            pos += non_ws.trailing_zeros() as usize;
            return pos;
        }

        pos += 16;
    }

    // Scalar tail for the remaining < 16 bytes.
    super::scalar::find_whitespace_end(bytes, pos)
}

/// Public entry point — always delegates to the SSE2 implementation.
#[cfg(target_arch = "x86_64")]
#[inline]
pub fn find_whitespace_end(bytes: &[u8], start: usize) -> usize {
    // SAFETY: SSE2 is unconditionally available on x86_64.
    unsafe { find_whitespace_end_sse2(bytes, start) }
}

/// Which of the 16 bytes can continue an identifier, one bit per byte.
///
/// # Safety
/// SSE2 only, which every x86_64 target has.
#[cfg(all(feature = "simd-lexer", target_endian = "little"))]
#[inline(always)]
unsafe fn ident_mask(v: __m128i) -> u32 {
    // `x - lo < n` unsigned, written with SSE2's signed compare by biasing with 0x80.
    let within = |x: __m128i, lo: u8, n: i8| {
        _mm_cmplt_epi8(_mm_add_epi8(x, _mm_set1_epi8(0x80u8.wrapping_sub(lo) as i8)), _mm_set1_epi8(-128 + n))
    };
    let letter = within(_mm_or_si128(v, _mm_set1_epi8(0x20)), b'a', 26);
    let digit = within(v, b'0', 10);
    let under = _mm_cmpeq_epi8(v, _mm_set1_epi8(b'_' as i8));
    _mm_movemask_epi8(_mm_or_si128(_mm_or_si128(letter, digit), under)) as u32
}

/// SSE2 identifier scan: one 16 byte load for any run shorter than 16.
#[cfg(all(feature = "simd-lexer", target_endian = "little"))]
#[inline(always)]
pub(super) fn find_ident_end(bytes: &[u8], start: usize) -> usize {
    let mut pos = start;
    while let Some(chunk) = bytes.get(pos..pos + 16) {
        // SAFETY: `chunk` is 16 readable bytes, the load has no alignment rule, and
        // SSE2 is part of the x86_64 baseline.
        let mask = unsafe { ident_mask(_mm_loadu_si128(chunk.as_ptr().cast())) };
        // The upper 16 bits of `mask` are zero, so this is at most 16.
        let run = (!mask).trailing_zeros() as usize;
        pos += run;
        if run < 16 {
            return pos;
        }
    }
    super::scalar::find_ident_end(bytes, pos)
}

#[cfg(all(test, feature = "simd-lexer", target_endian = "little"))]
mod simd_lexer_tests {
    use super::*;
    use super::super::scalar;

    /// Every byte value after every run length up to two and a half chunks, from
    /// several start offsets, against the byte-at-a-time scans.
    #[test]
    fn simd_scans_agree_with_scalar_on_every_byte_and_length() {
        for byte in 0..=255u8 {
            for len in 0..40 {
                for (fill, tail) in [(b'a', &b"zz_9 ;x"[..]), (b' ', &b"  \n\t\r x"[..])] {
                    let mut s = vec![fill; len];
                    s.push(byte);
                    s.extend_from_slice(tail);
                    for start in 0..s.len().min(4) {
                        assert_eq!(find_ident_end(&s, start), scalar::find_ident_end(&s, start),
                                   "ident: byte {byte:#04x} after {len}, from {start}");
                        assert_eq!(find_whitespace_end(&s, start), scalar::find_whitespace_end(&s, start),
                                   "blank: byte {byte:#04x} after {len}, from {start}");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse2_finds_end_of_spaces() {
        let s: Vec<u8> = b"         X".to_vec(); // 9 spaces then X
        assert_eq!(find_whitespace_end(&s, 0), 9);
    }

    #[test]
    fn sse2_handles_17_byte_block() {
        // Spans the 16-byte boundary; tests scalar tail.
        let mut s = vec![b' '; 17];
        s.push(b'X');
        assert_eq!(find_whitespace_end(&s, 0), 17);
    }

    #[test]
    fn sse2_mixed_whitespace_types() {
        let s = b" \t\r\n \t\r\n \t\r\n \t\r\nZ";
        assert_eq!(find_whitespace_end(s, 0), 16);
    }

    #[test]
    fn sse2_empty() {
        assert_eq!(find_whitespace_end(b"", 0), 0);
    }

    #[test]
    fn sse2_no_leading_whitespace() {
        assert_eq!(find_whitespace_end(b"hello world", 0), 0);
    }

    #[test]
    fn sse2_all_whitespace() {
        let s = vec![b' '; 64];
        assert_eq!(find_whitespace_end(&s, 0), 64);
    }
      }
