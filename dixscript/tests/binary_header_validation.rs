// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "tests/binary_header_validation.rs"
// ============================================================================
//! The header of a binary file is checked before anything else in the file is read.
//!
//! `BinaryHeader::validate` checked the magic number, the format version, the section count
//! and the position of the offset table, but the unpackers never called it, so a file with
//! any of them wrong was read as if it were fine. Both `unpack` and `unpack_document` now
//! validate the header right after they read it.
//!
//! The offset table that follows is checked too: an entry whose offset or length is negative, or
//! that reaches past the end of the data, is rejected. A negative offset or length used to
//! panic when the section was cut out of the data.
//!
//! The tests patch one field of the header (or of the first offset table entry) of a real
//! packed file at a time, recompute the checksum (which is what makes the file reach the
//! check at all) and require that both unpack paths reject it with the message of that
//! field, and that the values just inside each limit are not rejected for that reason.
//!
//! Run with: `cargo test --test binary_header_validation`

use std::panic::{catch_unwind, AssertUnwindSafe};

use std::io::Cursor;

use dixscript::Compiler::Core::BinarySerialization::{
    BinaryHeader, BinaryPacker, BinaryUnpacker, ChecksumValidator, SectionOffset,
};
use dixscript::Runtime::DixLoader;

/// What an unpack path did with a file.
#[derive(Debug)]
enum Outcome {
    Accepted,
    Rejected(String),
    Panicked,
}

const SOURCE: &str = "@ENUMS(\n  Colour { RED = 1, GREEN = 2 }\n)\n\n@DATA(\n  shade<enum> = Colour.RED\n  label = \"header\"\n)\n";

fn packed() -> Vec<u8> {
    let document = DixLoader::new_silent()
        .compile_to_document_from_str(SOURCE, "header")
        .expect("the source compiles");
    let packed = BinaryPacker::new().pack_document(&document);
    assert!(packed.is_success, "packing failed: {:?}", packed.errors);
    packed.binary_data
}

/// The file with `bytes` written at `at` and the checksum recomputed.
fn patched(file: &[u8], at: usize, bytes: &[u8]) -> Vec<u8> {
    let mut data = file[..file.len() - 32].to_vec();
    data[at..at + bytes.len()].copy_from_slice(bytes);
    ChecksumValidator::append_checksum(&data)
}

fn outcomes(file: &[u8]) -> [(&'static str, Outcome); 2] {
    let owned = match catch_unwind(AssertUnwindSafe(|| BinaryUnpacker::new().unpack(file))) {
        Ok(result) if result.is_success => Outcome::Accepted,
        Ok(result) => Outcome::Rejected(result.errors.join("; ")),
        Err(_) => Outcome::Panicked,
    };
    let document = match catch_unwind(AssertUnwindSafe(|| BinaryUnpacker::new().unpack_document(file))) {
        Ok(result) if result.is_success => Outcome::Accepted,
        Ok(result) => Outcome::Rejected(result.errors.join("; ")),
        Err(_) => Outcome::Panicked,
    };
    [("unpack", owned), ("unpack_document", document)]
}

/// Every unpack path whose outcome is not a rejection that names `message`.
fn not_rejected_with(file: &[u8], message: &str) -> Vec<String> {
    outcomes(file)
        .into_iter()
        .filter_map(|(name, outcome)| match outcome {
            Outcome::Rejected(text) if text.contains(message) => None,
            other => Some(format!("{name}: {other:?}")),
        })
        .collect()
}

/// Every unpack path that panicked, or rejected the file for the reason `message` names.
fn rejected_for_or_panicked(file: &[u8], message: &str) -> Vec<String> {
    outcomes(file)
        .into_iter()
        .filter_map(|(name, outcome)| match outcome {
            Outcome::Panicked => Some(format!("{name}: panicked")),
            Outcome::Rejected(text) if text.contains(message) => Some(format!("{name}: {text}")),
            _ => None,
        })
        .collect()
}

#[test]
fn the_unmodified_file_unpacks_on_both_paths() {
    let file = packed();
    for (name, outcome) in outcomes(&file) {
        assert!(matches!(outcome, Outcome::Accepted), "{name}: {outcome:?}");
    }
}

#[test]
fn a_wrong_magic_number_is_rejected() {
    let file = packed();
    for magic in [0u32, 0x4D44_4959, 0x5849_444D, u32::MAX] {
        let bad = not_rejected_with(&patched(&file, 0, &magic.to_le_bytes()), "Invalid magic number");
        assert!(bad.is_empty(), "magic {magic:#010X}: {bad:?}");
    }
}

#[test]
fn a_wrong_format_version_is_rejected() {
    let file = packed();
    // The version is three bytes after the magic number: major, minor, patch.
    for (at, value) in [(4usize, 0u8), (4, 2), (5, 1), (5, 255), (6, 1), (6, 255)] {
        let bad = not_rejected_with(&patched(&file, at, &[value]), "Invalid version");
        assert!(bad.is_empty(), "version byte {at} = {value}: {bad:?}");
    }
}

#[test]
fn a_section_count_outside_the_limits_is_rejected() {
    let file = packed();
    for count in [11i32, 100, i32::MAX, -1, i32::MIN] {
        let bad = not_rejected_with(&patched(&file, 8, &count.to_le_bytes()), &format!("Invalid section count: {count}"));
        assert!(bad.is_empty(), "section count {count}: {bad:?}");
    }
}

#[test]
fn a_section_count_at_the_limit_is_not_rejected_for_its_value() {
    let file = packed();
    // Ten sections is the most a header may claim. The file does not hold ten, so it is
    // rejected further on, but not for the count.
    for count in [0i32, 10] {
        let bad = rejected_for_or_panicked(&patched(&file, 8, &count.to_le_bytes()), "Invalid section count");
        assert!(bad.is_empty(), "section count {count}: {bad:?}");
    }
}

#[test]
fn an_offset_table_inside_the_header_is_rejected() {
    let file = packed();
    for position in [0i32, 1, 15, -1, i32::MIN] {
        let bad = not_rejected_with(
            &patched(&file, 12, &position.to_le_bytes()),
            &format!("Invalid offset table position: {position}"),
        );
        assert!(bad.is_empty(), "offset table position {position}: {bad:?}");
    }
}

#[test]
fn an_offset_table_right_after_the_header_is_not_rejected_for_its_position() {
    let file = packed();
    // Position 16 is the first byte after the header. The table is not there, so the file is
    // rejected or read as something else, but not for the position.
    let bad = rejected_for_or_panicked(&patched(&file, 12, &16i32.to_le_bytes()), "Invalid offset table position");
    assert!(bad.is_empty(), "{bad:?}");
}

// ---- the offset table ---------------------------------------------------------------------

/// Where the offset table starts, its first entry, and the length of the data the checksum
/// covers.
fn first_entry(file: &[u8]) -> (usize, SectionOffset, usize) {
    let header = BinaryHeader::read_from(&mut Cursor::new(&file[..])).expect("the header reads");
    let table = header.offset_table_position as usize;
    let entry = SectionOffset::read_from(&mut Cursor::new(&file[table..])).expect("the first entry reads");
    // An entry is the section id (4 bytes), then the offset and the length.
    assert_eq!(i32::from_le_bytes(file[table + 4..table + 8].try_into().unwrap()), entry.offset);
    assert_eq!(i32::from_le_bytes(file[table + 8..table + 12].try_into().unwrap()), entry.length);
    (table, entry, file.len() - 32)
}

#[test]
fn an_offset_table_entry_outside_the_data_is_rejected() {
    let file = packed();
    let (table, entry, data_length) = first_entry(&file);
    let mut bad = Vec::new();

    for value in [-1i32, i32::MIN, i32::MAX] {
        for (field, at) in [("offset", table + 4), ("length", table + 8)] {
            for problem in not_rejected_with(&patched(&file, at, &value.to_le_bytes()), "lies outside the data") {
                bad.push(format!("{field} = {value}: {problem}"));
            }
        }
    }
    // The end of the section just past the data, and an end that overflows an `i32`.
    let past = (data_length as i32 - entry.offset) + 1;
    for problem in not_rejected_with(&patched(&file, table + 8, &past.to_le_bytes()), "lies outside the data") {
        bad.push(format!("length = {past}: {problem}"));
    }
    let mut both = patched(&file, table + 4, &i32::MAX.to_le_bytes());
    both = patched(&both, table + 8, &i32::MAX.to_le_bytes());
    for problem in not_rejected_with(&both, "lies outside the data") {
        bad.push(format!("offset and length = i32::MAX: {problem}"));
    }
    assert!(bad.is_empty(), "not rejected:\n{}", bad.join("\n"));
}

#[test]
fn an_offset_table_entry_that_ends_exactly_at_the_data_is_not_rejected_for_its_end() {
    let file = packed();
    let (table, entry, data_length) = first_entry(&file);
    let exact = data_length as i32 - entry.offset;
    let bad = rejected_for_or_panicked(&patched(&file, table + 8, &exact.to_le_bytes()), "lies outside the data");
    assert!(bad.is_empty(), "{bad:?}");
}
