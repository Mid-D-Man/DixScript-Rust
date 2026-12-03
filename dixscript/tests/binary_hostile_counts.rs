// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "tests/binary_hostile_counts.rs"
// ============================================================================
//! A count read from a binary file is a claim, not a fact.
//!
//! The section readers and the offset table used to size a `Vec` straight from the count
//! they had just read, so four bytes in a file with a valid checksum could ask for tens of
//! gigabytes (an allocation failure aborts the process) or, as a negative number, panic with
//! a capacity overflow. The readers now reject a negative count with an error and reserve at
//! most a fixed number of elements before they have seen any of them.
//!
//! The tests feed hand-made sections to each reader, patch the header and the first enum of
//! a real packed file (recomputing the checksum, which is what makes the file reach the
//! readers at all), and check the other direction too: counts above the reservation cap in a
//! real file still read in full, and empty sections are still accepted.
//!
//! Run with: `cargo test --test binary_hostile_counts`

use std::io::Cursor;
use std::panic::{catch_unwind, AssertUnwindSafe};

use dixscript::Compiler::AST::arena::Arena;
use dixscript::Compiler::Core::BinarySerialization::{
    BinaryHeader, BinaryPacker, BinarySerializationContext, BinaryUnpacker, ChecksumValidator,
    ConfigSectionReader, DataSectionReader, EnumsSectionReader, SectionId, SectionOffset,
    SecuritySectionReader, ValueDecoder,
};
use dixscript::Runtime::DixLoader;

/// Counts a hostile file can claim: the largest `i32`, the four letters "Colo" read as a
/// little-endian count (what a zeroed name length makes of an enum named "Colour", 48 bytes
/// per field, 89,730,112,656 bytes in all), and the two negative extremes.
const HOSTILE: [i32; 4] = [i32::MAX, 1_869_377_347, -1, i32::MIN];

/// What a reader or the unpacker did with its input.
#[derive(Debug, PartialEq)]
enum Read {
    Accepted,
    Rejected(String),
    Panicked,
}

#[derive(Debug, Clone, Copy)]
enum Which {
    Config,
    Enums,
    Security,
    SecurityDocument,
    Data,
    DataDocument,
}

const ALL_READERS: [Which; 6] = [
    Which::Config,
    Which::Enums,
    Which::Security,
    Which::SecurityDocument,
    Which::Data,
    Which::DataDocument,
];

fn int(value: i32) -> Vec<u8> {
    value.to_le_bytes().to_vec()
}

fn text(value: &str) -> Vec<u8> {
    let mut bytes = int(value.len() as i32);
    bytes.extend_from_slice(value.as_bytes());
    bytes
}

/// A section as the readers expect it: id, length, body.
fn framed(id: SectionId, body: &[u8]) -> (Vec<u8>, SectionOffset) {
    let mut bytes = (id as u32).to_le_bytes().to_vec();
    bytes.extend(int(body.len() as i32));
    bytes.extend_from_slice(body);
    let offset = SectionOffset::new(id, 16, bytes.len() as i32);
    (bytes, offset)
}

fn read_section(which: Which, body: &[u8]) -> Read {
    let id = match which {
        Which::Config => SectionId::Config,
        Which::Enums => SectionId::Enums,
        Which::Security | Which::SecurityDocument => SectionId::Security,
        Which::Data | Which::DataDocument => SectionId::Data,
    };
    let (bytes, offset) = framed(id, body);
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let mut ctx = BinarySerializationContext::new();
        let mut decoder = ValueDecoder::new();
        let mut cursor = Cursor::new(bytes);
        let mut arena = Arena::new();
        match which {
            Which::Config => ConfigSectionReader::new(&mut ctx, &mut decoder)
                .read_section(&mut cursor, &offset)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            Which::Enums => EnumsSectionReader::new(&mut ctx)
                .read_section(&mut cursor, &offset)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            Which::Security => SecuritySectionReader::new(&mut ctx, &mut decoder)
                .read_section(&mut cursor, &offset)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            Which::SecurityDocument => SecuritySectionReader::new(&mut ctx, &mut decoder)
                .read_document_section(&mut cursor, &offset, &mut arena)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            Which::Data => DataSectionReader::new(&mut ctx, &mut decoder)
                .read_section(&mut cursor, &offset)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            Which::DataDocument => DataSectionReader::new(&mut ctx, &mut decoder)
                .read_document_section(&mut cursor, &offset, &mut arena)
                .map(|_| ())
                .map_err(|e| e.to_string()),
        }
    }));
    match outcome {
        Ok(Ok(())) => Read::Accepted,
        Ok(Err(message)) => Read::Rejected(message),
        Err(_) => Read::Panicked,
    }
}

/// Every `(reader, count)` pair in `cases` whose body was not rejected, as text for the
/// failure message. An empty list means every hostile body was turned into an error.
fn not_rejected(cases: &[(Which, Vec<u8>)]) -> Vec<String> {
    cases
        .iter()
        .filter_map(|(which, body)| match read_section(*which, body) {
            Read::Rejected(_) => None,
            other => Some(format!("{which:?} with body {body:?}: {other:?}")),
        })
        .collect()
}

#[test]
fn a_hostile_entry_count_in_a_section_header_is_an_error() {
    let mut cases = Vec::new();
    for which in ALL_READERS {
        for count in HOSTILE {
            cases.push((which, int(count)));
        }
    }
    let bad = not_rejected(&cases);
    assert!(bad.is_empty(), "not rejected:\n{}", bad.join("\n"));
}

#[test]
fn a_hostile_count_below_the_section_header_is_an_error() {
    let mut cases = Vec::new();
    for count in HOSTILE {
        // One enum named "E" claiming `count` fields.
        let mut enums = int(1);
        enums.extend(text("E"));
        enums.extend(int(count));
        cases.push((Which::Enums, enums));

        // One security block claiming `count` fields, read by the owned and document readers.
        let mut security = int(1);
        security.extend(text("block"));
        security.extend(int(count));
        cases.push((Which::Security, security.clone()));
        cases.push((Which::SecurityDocument, security));

        // One table claiming `count` properties, one group array claiming `count` items.
        let mut table = int(1);
        table.push(0x02);
        table.extend(text("t"));
        table.extend(int(count));
        cases.push((Which::Data, table.clone()));
        cases.push((Which::DataDocument, table));

        let mut group = int(1);
        group.push(0x03);
        group.extend(text("g"));
        group.extend(int(count));
        cases.push((Which::Data, group.clone()));
        cases.push((Which::DataDocument, group));
    }
    let bad = not_rejected(&cases);
    assert!(bad.is_empty(), "not rejected:\n{}", bad.join("\n"));
}

#[test]
fn a_negative_count_is_named_in_the_error() {
    for which in ALL_READERS {
        match read_section(which, &int(-7)) {
            Read::Rejected(message) => {
                assert!(message.contains("-7"), "{which:?}: the error should name the count: {message}");
            }
            other => panic!("{which:?}: a count of -7 was {other:?}"),
        }
    }
}

#[test]
fn empty_sections_are_still_accepted() {
    for which in ALL_READERS {
        assert_eq!(read_section(which, &int(0)), Read::Accepted, "{which:?}");
    }
}

// ---- a real packed file -------------------------------------------------------------------

const FILE_SOURCE: &str = "@ENUMS(\n  Colour { RED = 1, GREEN = 2 }\n)\n\n@DATA(\n  shade<enum> = Colour.RED\n  label = \"hostile\"\n)\n";

fn packed(source: &str) -> Vec<u8> {
    let document = DixLoader::new_silent()
        .compile_to_document_from_str(source, "hostile")
        .expect("the source compiles");
    let packed = BinaryPacker::new().pack_document(&document);
    assert!(packed.is_success, "packing failed: {:?}", packed.errors);
    packed.binary_data
}

/// The file with the four bytes at `at` replaced and the checksum recomputed, so the change
/// reaches the readers instead of stopping at the checksum.
fn patched(file: &[u8], at: usize, value: i32) -> Vec<u8> {
    let mut data = file[..file.len() - 32].to_vec();
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    ChecksumValidator::append_checksum(&data)
}

fn unpack_owned(file: &[u8]) -> Read {
    match catch_unwind(AssertUnwindSafe(|| BinaryUnpacker::new().unpack(file))) {
        Ok(result) if result.is_success => Read::Accepted,
        Ok(result) => Read::Rejected(result.errors.join("; ")),
        Err(_) => Read::Panicked,
    }
}

fn unpack_document(file: &[u8]) -> Read {
    match catch_unwind(AssertUnwindSafe(|| BinaryUnpacker::new().unpack_document(file))) {
        Ok(result) if result.is_success => Read::Accepted,
        Ok(result) => Read::Rejected(result.errors.join("; ")),
        Err(_) => Read::Panicked,
    }
}

/// Both unpack paths must reject `file`; the list holds what each did when it did not.
fn both_reject(file: &[u8]) -> Vec<String> {
    let mut bad = Vec::new();
    for (name, outcome) in [("unpack", unpack_owned(file)), ("unpack_document", unpack_document(file))] {
        if !matches!(outcome, Read::Rejected(_)) {
            bad.push(format!("{name}: {outcome:?}"));
        }
    }
    bad
}

#[test]
fn the_unmodified_file_unpacks_on_both_paths() {
    let file = packed(FILE_SOURCE);
    assert_eq!(unpack_owned(&file), Read::Accepted);
    assert_eq!(unpack_document(&file), Read::Accepted);
}

#[test]
fn a_hostile_section_count_in_the_header_is_an_error() {
    let file = packed(FILE_SOURCE);
    // The header is magic (4), version (3), flags (1), section count (4), table position (4).
    let header = BinaryHeader::read_from(&mut Cursor::new(&file[..])).expect("the header reads");
    assert_eq!(
        i32::from_le_bytes(file[8..12].try_into().unwrap()),
        header.section_count,
        "the section count is not where this test patches it"
    );
    for count in HOSTILE {
        let bad = both_reject(&patched(&file, 8, count));
        assert!(bad.is_empty(), "section count {count} was not rejected: {bad:?}");
    }
}

#[test]
fn text_read_as_an_enum_field_count_is_an_error() {
    let file = packed(FILE_SOURCE);
    let header = BinaryHeader::read_from(&mut Cursor::new(&file[..])).expect("the header reads");

    let mut table = Cursor::new(&file[header.offset_table_position as usize..]);
    let enums = (0..header.section_count)
        .map(|_| SectionOffset::read_from(&mut table).expect("an offset table entry"))
        .find(|entry| entry.section_id == SectionId::Enums)
        .expect("the file has an @ENUMS section");

    // Section id (4), length (4), enum count (4), then the first enum's name length. Zeroing
    // it makes the name empty and the next four bytes of the name the field count.
    let name_length_at = enums.offset as usize + 12;
    assert_eq!(
        i32::from_le_bytes(file[name_length_at..name_length_at + 4].try_into().unwrap()),
        "Colour".len() as i32,
        "the name length is not where this test patches it"
    );
    let bad = both_reject(&patched(&file, name_length_at, 0));
    assert!(bad.is_empty(), "text read as a count was not rejected: {bad:?}");
}

#[test]
fn counts_above_the_reservation_cap_still_read_in_full() {
    const PROPERTIES: usize = 3000;
    const FIELDS: usize = 2500;

    let fields: Vec<String> = (0..FIELDS).map(|i| format!("F{i} = {i}")).collect();
    let mut source = format!("@ENUMS(\n  Big {{ {} }}\n)\n\n@DATA(\n", fields.join(", "));
    for i in 0..PROPERTIES {
        source.push_str(&format!("  p{i} = {i}\n"));
    }
    source.push_str(")\n");
    let file = packed(&source);

    let owned = BinaryUnpacker::new().unpack(&file);
    assert!(owned.is_success, "unpack failed: {:?}", owned.errors);
    let ast = owned.ast.expect("an AST");
    assert_eq!(ast.data.expect("data").entries.len(), PROPERTIES);
    assert_eq!(ast.enums.expect("enums").enums[0].fields.len(), FIELDS);

    let document = BinaryUnpacker::new().unpack_document(&file);
    assert!(document.is_success, "unpack_document failed: {:?}", document.errors);
    let ast = document.document.expect("a document").export();
    assert_eq!(ast.data.expect("data").entries.len(), PROPERTIES);
    assert_eq!(ast.enums.expect("enums").enums[0].fields.len(), FIELDS);
}
