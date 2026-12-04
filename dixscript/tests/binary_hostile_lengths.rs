// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "tests/binary_hostile_lengths.rs"
// ============================================================================
//! A length read from a binary file is a claim, not a fact.
//!
//! The section readers and the value decoder read the length of a name or an object key and
//! then allocated a buffer of exactly that size, so four bytes in a file with a valid checksum
//! could ask for gigabytes, or, as a negative number, panic with a capacity overflow. A
//! negative length is now an error, and a buffer is filled from the data that is there: it is
//! reserved up front only for short strings and grows with the bytes that actually arrive.
//!
//! The tests give each reader a hand-made section whose first name has a hostile length, patch
//! the first enum name of a real packed file (recomputing the checksum, which is what makes the
//! file reach the readers at all), and check the other direction: empty names are accepted and
//! names longer than the up-front reservation read in full.
//!
//! Run with: `cargo test --test binary_hostile_lengths`

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Cursor;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};

use dixscript::Compiler::AST::arena::Arena;
use dixscript::Compiler::AST::Value;
use dixscript::Compiler::Core::BinarySerialization::{
    BinaryHeader, BinaryPacker, BinarySerializationContext, BinaryUnpacker, ChecksumValidator,
    ConfigSectionReader, DataSectionReader, EnumsSectionReader, SectionId, SectionOffset,
    SecuritySectionReader, ValueDecoder,
};
use dixscript::Runtime::DixLoader;

/// The largest single allocation any code in this test binary has asked for. Whether a huge
/// zeroed buffer is refused or handed out lazily depends on the machine, so a test that only
/// looks at the result cannot tell an allocation of what the file claims from one of what is
/// there; this can.
static LARGEST_REQUEST: AtomicUsize = AtomicUsize::new(0);

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LARGEST_REQUEST.fetch_max(layout.size(), Ordering::Relaxed);
        System.alloc(layout)
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        LARGEST_REQUEST.fetch_max(layout.size(), Ordering::Relaxed);
        System.alloc_zeroed(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        LARGEST_REQUEST.fetch_max(new_size, Ordering::Relaxed);
        System.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Lengths a hostile file can claim: the largest `i32`, two billion bytes, and the two
/// negative extremes.
const HOSTILE: [i32; 4] = [i32::MAX, 2_000_000_000, -1, i32::MIN];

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
    ValueOwned,
    ValueDocument,
}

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

fn read(which: Which, body: &[u8]) -> Read {
    let id = match which {
        Which::Config => SectionId::Config,
        Which::Enums => SectionId::Enums,
        Which::Security | Which::SecurityDocument => SectionId::Security,
        _ => SectionId::Data,
    };
    let (bytes, offset) = framed(id, body);
    let raw = body.to_vec();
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
            Which::ValueOwned => decoder
                .decode_value(&mut Cursor::new(raw), &mut ctx)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            Which::ValueDocument => decoder
                .decode_node(&mut Cursor::new(raw), &mut arena, &mut ctx)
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

/// Every `(reader, body)` pair in `cases` that was not rejected, as text for the failure
/// message. An empty list means every hostile body was turned into an error.
fn not_rejected(cases: &[(Which, Vec<u8>)]) -> Vec<String> {
    cases
        .iter()
        .filter_map(|(which, body)| match read(*which, body) {
            Read::Rejected(_) => None,
            other => Some(format!("{which:?} with body {body:?}: {other:?}")),
        })
        .collect()
}

/// A body for every place a name or a key is read, with `length` as the first length.
fn hostile_bodies(length: i32) -> Vec<(Which, Vec<u8>)> {
    let mut cases = Vec::new();

    // A config entry key.
    cases.push((Which::Config, [int(1), int(length)].concat()));

    // An enum name, and the name of a field of an enum.
    cases.push((Which::Enums, [int(1), int(length)].concat()));
    cases.push((Which::Enums, [int(1), text("E"), int(1), int(length)].concat()));

    // A security block name, and the name of a field of a block, in both readers.
    for which in [Which::Security, Which::SecurityDocument] {
        cases.push((which, [int(1), int(length)].concat()));
        cases.push((which, [int(1), text("b"), int(1), int(length)].concat()));
    }

    // The name of a simple property, the path of a table and of a group array, and the name of
    // a property of a table, in both readers.
    for which in [Which::Data, Which::DataDocument] {
        cases.push((which, [int(1), vec![0x01], int(length)].concat()));
        cases.push((which, [int(1), vec![0x02], int(length)].concat()));
        cases.push((which, [int(1), vec![0x03], int(length)].concat()));
        cases.push((which, [int(1), vec![0x02], text("t"), int(1), int(length)].concat()));
    }

    // The key of an object value, in both decoders: tag 0x09, one property.
    for which in [Which::ValueOwned, Which::ValueDocument] {
        cases.push((which, [vec![0x09], int(1), int(length)].concat()));
    }
    cases
}

#[test]
fn a_hostile_length_is_an_error_in_every_reader() {
    let cases: Vec<_> = HOSTILE.iter().flat_map(|&length| hostile_bodies(length)).collect();
    assert!(cases.len() >= 4 * 17, "only {} cases were built", cases.len());
    let bad = not_rejected(&cases);
    assert!(bad.is_empty(), "not rejected:\n{}", bad.join("\n"));
}

#[test]
fn a_hostile_length_never_allocates_what_it_claims() {
    // The other tests in this binary allocate far less than this at a time (the largest is a
    // name of 70,000 bytes), so a request this size can only come from a claimed length.
    const LIMIT: usize = 16 * 1024 * 1024;

    for length in [i32::MAX, 2_000_000_000, 100_000_000] {
        for (which, body) in hostile_bodies(length) {
            let outcome = read(which, &body);
            assert!(matches!(outcome, Read::Rejected(_)), "{which:?} with a length of {length}: {outcome:?}");
        }
    }
    let largest = LARGEST_REQUEST.load(Ordering::Relaxed);
    assert!(largest < LIMIT, "a request for {largest} bytes was made while reading hostile lengths");
}

#[test]
fn a_negative_length_is_named_in_the_error() {
    for (which, body) in hostile_bodies(-7) {
        match read(which, &body) {
            Read::Rejected(message) => {
                assert!(message.contains("-7"), "{which:?}: the error should name the length: {message}");
            }
            other => panic!("{which:?}: a length of -7 was {other:?}"),
        }
    }
}

#[test]
fn empty_names_are_still_accepted() {
    // An enum with an empty name and no fields; a security block with an empty name and no
    // fields, in both readers.
    assert_eq!(read(Which::Enums, &[int(1), text(""), int(0)].concat()), Read::Accepted);
    for which in [Which::Security, Which::SecurityDocument] {
        assert_eq!(read(which, &[int(1), text(""), int(0)].concat()), Read::Accepted, "{which:?}");
    }
    // An object with a property whose key is empty and whose value is null (tag 0x07).
    for which in [Which::ValueOwned, Which::ValueDocument] {
        assert_eq!(read(which, &[vec![0x09], int(1), text(""), vec![0x07]].concat()), Read::Accepted, "{which:?}");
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

#[test]
fn a_hostile_length_in_a_real_file_is_an_error_on_both_unpack_paths() {
    let file = packed(FILE_SOURCE);
    assert_eq!(unpack_owned(&file), Read::Accepted);
    assert_eq!(unpack_document(&file), Read::Accepted);

    let header = BinaryHeader::read_from(&mut Cursor::new(&file[..])).expect("the header reads");
    let mut table = Cursor::new(&file[header.offset_table_position as usize..]);
    let enums = (0..header.section_count)
        .map(|_| SectionOffset::read_from(&mut table).expect("an offset table entry"))
        .find(|entry| entry.section_id == SectionId::Enums)
        .expect("the file has an @ENUMS section");

    // Section id (4), length (4), enum count (4), then the name length of the first enum.
    let name_length_at = enums.offset as usize + 12;
    assert_eq!(
        i32::from_le_bytes(file[name_length_at..name_length_at + 4].try_into().unwrap()),
        "Colour".len() as i32,
        "the name length is not where this test patches it"
    );
    let mut bad = Vec::new();
    for length in HOSTILE {
        let hostile = patched(&file, name_length_at, length);
        for (name, outcome) in [("unpack", unpack_owned(&hostile)), ("unpack_document", unpack_document(&hostile))] {
            if !matches!(outcome, Read::Rejected(_)) {
                bad.push(format!("{name} with a name length of {length}: {outcome:?}"));
            }
        }
    }
    assert!(bad.is_empty(), "not rejected:\n{}", bad.join("\n"));
}

#[test]
fn names_longer_than_the_up_front_reservation_still_read_in_full() {
    // Lengths around the 4,096 bytes a name is read into without growing, and well beyond.
    let lengths = [4095usize, 4096, 4097, 5000, 70_000];
    let mut source = String::new();
    source.push_str(&format!("@ENUMS(\n  E{} {{ A = 1 }}\n)\n\n@DATA(\n", "e".repeat(lengths[3])));
    for (i, length) in lengths.iter().enumerate() {
        source.push_str(&format!("  p{i}{} = {i}\n", "n".repeat(*length)));
    }
    source.push_str(&format!("  holder = {{ k{} = 1 }}\n)\n", "k".repeat(lengths[4])));
    let file = packed(&source);

    let owned = BinaryUnpacker::new().unpack(&file);
    assert!(owned.is_success, "unpack failed: {:?}", owned.errors);
    let owned = owned.ast.expect("an AST");
    let document = BinaryUnpacker::new().unpack_document(&file);
    assert!(document.is_success, "unpack_document failed: {:?}", document.errors);
    let exported = document.document.expect("a document").export();

    for ast in [&owned, &exported] {
        assert_eq!(ast.enums.as_ref().expect("enums").enums[0].name.len(), lengths[3] + 1);
        let entries = &ast.data.as_ref().expect("data").entries;
        let names: Vec<usize> = entries
            .iter()
            .filter_map(|entry| match entry {
                dixscript::Compiler::AST::DataEntry::SimpleProperty { name, .. } => Some(name.len()),
                _ => None,
            })
            .collect();
        let expected: Vec<usize> = lengths.iter().map(|length| length + 2).collect();
        assert_eq!(&names[..lengths.len()], &expected[..]);
        let key_length = entries
            .iter()
            .find_map(|entry| match entry {
                dixscript::Compiler::AST::DataEntry::SimpleProperty { name, value: Value::Object { properties, .. }, .. }
                    if name == "holder" =>
                {
                    Some(properties[0].key.len())
                }
                dixscript::Compiler::AST::DataEntry::ObjectProperty { name, object, .. } if name == "holder" => {
                    match &**object {
                        Value::Object { properties, .. } => Some(properties[0].key.len()),
                        _ => None,
                    }
                }
                _ => None,
            })
            .expect("the object property is there");
        assert_eq!(key_length, lengths[4] + 1);
    }
}
