// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "Compiler/Core/BinarySerialization/binary_serialization_context.rs"
// ============================================================================
//! Maintains state during binary serialization/deserialization

use std::collections::HashMap;
use crate::ErrorManager::{ErrorManager, DebugConfig};
use crate::ErrorManager::ErrorTypes::BinarySerializationErrorType;
use super::binary_format::{
    MAX_NESTING_DEPTH, MAX_STRING_LENGTH, MAX_ARRAY_LENGTH,
    MAX_OBJECT_PROPERTIES, ValueTypeTag, SectionId,
};

/// The most elements a reader reserves room for before it has read any of them.
///
/// A count in a file is a claim by the bytes being read, so it must not size an allocation.
/// A vector reserved up to this many elements and grown by pushes costs a few reallocations
/// on a large section and nothing on a small one.
pub(crate) const MAX_PREALLOCATED_ELEMENTS: usize = 1024;

/// The most bytes a buffer sized from a length in a file is reserved for before any of them
/// has arrived. Longer strings are read into a buffer that grows with the data that is there.
pub(crate) const MAX_PREALLOCATED_BYTES: usize = 4096;

/// Reads exactly `length` bytes, reserving room for them only as they arrive.
///
/// A length read from a file is a claim, so it must not size an allocation: up to
/// `MAX_PREALLOCATED_BYTES` the buffer is allocated at its final size, as `read_exact` into a
/// zeroed vector would, and beyond that it grows while the bytes are read, so the memory used is
/// bounded by the data that is present and not by what the file claims. Fewer bytes than
/// `length` is the same `UnexpectedEof` error `read_exact` gives.
pub(crate) fn read_exact_vec<R: std::io::Read>(reader: &mut R, length: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    if length <= MAX_PREALLOCATED_BYTES {
        let mut bytes = vec![0u8; length];
        reader.read_exact(&mut bytes)?;
        return Ok(bytes);
    }
    let mut bytes = Vec::with_capacity(MAX_PREALLOCATED_BYTES);
    reader.by_ref().take(length as u64).read_to_end(&mut bytes)?;
    if bytes.len() < length {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "failed to fill whole buffer",
        ));
    }
    Ok(bytes)
}

/// Tracks state during binary serialization/deserialization.
pub struct BinarySerializationContext {
    pub error_manager: ErrorManager,
    /// Cached at construction from the shared ErrorManager's debug mode.
    /// All log-gate decisions flow through this — never read debug_mode directly.
    pub debug_config: DebugConfig,
    scope_stack: Vec<String>,
    current_nesting_depth: usize,
    pub statistics: BinarySerializationStatistics,
}

impl BinarySerializationContext {
    pub fn new() -> Self {
       Self::new_with_error_manager(ErrorManager::new_isolated())
    }
    pub fn new_with_error_manager(error_manager: ErrorManager) -> Self {

        let debug_mode = error_manager.get_debug_mode();
        let debug_config = DebugConfig::from_debug_mode(debug_mode);

        BinarySerializationContext {
            error_manager,
            debug_config,
            scope_stack: Vec::new(),
            current_nesting_depth: 0,
            statistics: BinarySerializationStatistics::new(),
        }
    }
    /// Merge statistics collected by a parallel section task into this context.
    pub fn merge_statistics(&mut self, other: BinarySerializationStatistics) {
        for (k, v) in other.value_counts {
            *self.statistics.value_counts.entry(k).or_insert(0) += v;
        }
        for (k, v) in other.section_sizes {
            self.statistics.section_sizes.insert(k, v);
        }
        self.statistics.total_values += other.total_values;
    }

    pub fn enter_nested(&mut self, structure_type: &str) -> Result<(), String> {
        self.current_nesting_depth += 1;
        self.scope_stack.push(structure_type.to_string());
        if self.current_nesting_depth > MAX_NESTING_DEPTH {
            return Err(format!(
                "Nesting depth {} exceeds maximum {} at {}",
                self.current_nesting_depth,
                MAX_NESTING_DEPTH,
                self.get_current_scope()
            ));
        }
        Ok(())
    }

    pub fn exit_nested(&mut self) -> Result<(), String> {
        if self.current_nesting_depth == 0 {
            return Err("Cannot exit - not in nested structure".to_string());
        }
        self.scope_stack.pop();
        self.current_nesting_depth -= 1;
        Ok(())
    }

    pub fn can_enter_nested(&self) -> bool {
        self.current_nesting_depth < MAX_NESTING_DEPTH
    }

    pub fn nesting_depth(&self) -> usize {
        self.current_nesting_depth
    }

    pub fn validate_string_length(&self, length: usize) -> Result<(), String> {
        if length > MAX_STRING_LENGTH {
            return Err(format!(
                "String length {} exceeds maximum {} at {}",
                length,
                MAX_STRING_LENGTH,
                self.get_current_scope()
            ));
        }
        Ok(())
    }

    pub fn validate_array_length(&self, count: usize) -> Result<(), String> {
        if count > MAX_ARRAY_LENGTH {
            return Err(format!(
                "Array count {} exceeds maximum {} at {}",
                count,
                MAX_ARRAY_LENGTH,
                self.get_current_scope()
            ));
        }
        Ok(())
    }

    pub fn validate_object_property_count(&self, count: usize) -> Result<(), String> {
        if count > MAX_OBJECT_PROPERTIES {
            return Err(format!(
                "Object property count {} exceeds maximum {} at {}",
                count,
                MAX_OBJECT_PROPERTIES,
                self.get_current_scope()
            ));
        }
        Ok(())
    }

    /// Turns a count read from the stream into the number of elements to reserve room for.
    ///
    /// A negative count is an error. Any other count reserves at most
    /// `MAX_PREALLOCATED_ELEMENTS`; the vector grows as elements are read, and a count the data
    /// cannot back ends in a read error at the first element that is missing, not in an
    /// allocation of the size the file claims. `what` names the counted thing in the message.
    pub(crate) fn checked_capacity(&self, count: i32, what: &str) -> Result<usize, String> {
        if count < 0 {
            return Err(format!(
                "Invalid {} count: {} at {}",
                what,
                count,
                self.get_current_scope()
            ));
        }
        Ok((count as usize).min(MAX_PREALLOCATED_ELEMENTS))
    }

    /// Turns a length read from the stream into the number of bytes to read.
    ///
    /// A negative length is an error; any other length is returned as it is, and the bytes are
    /// read with `read_exact_vec`, which does not trust it for an allocation. `what` names the
    /// measured thing in the message.
    pub(crate) fn checked_length(&self, length: i32, what: &str) -> Result<usize, String> {
        if length < 0 {
            return Err(format!(
                "Invalid {} length: {} at {}",
                what,
                length,
                self.get_current_scope()
            ));
        }
        Ok(length as usize)
    }

    pub fn get_current_scope(&self) -> String {
        if self.scope_stack.is_empty() {
            "Root".to_string()
        } else {
            self.scope_stack.join(" > ")
        }
    }

    /// Report a non-fatal error to the shared ErrorManager.
    pub fn add_error(&self, error_type: BinarySerializationErrorType, message: String) {
        self.error_manager.add_binary_serialization_error(
            error_type,
            message,
            None,
            None,
            None,
            None,
        );
    }

    /// Log only when debug is enabled. Caller is responsible for gating
    /// any format!() calls in hot paths before calling this.
    pub fn log_debug(&self, message: &str) {
        if self.debug_config.is_enabled {
            self.error_manager.log_debug(message);
        }
    }

    pub fn log_info(&self, message: &str) {
        if self.debug_config.is_enabled {
            self.error_manager
                .log_info_with(|| format!("[BinarySerialization] {}", message));
        }
    }

    pub fn log_verbose(&self, message: &str) {
        if self.debug_config.is_verbose {
            self.error_manager
                .log_debug_with(|| format!("[BinarySerialization] {}", message));
        }
    }

    /// Lazy form of [`log_debug`](Self::log_debug): `message` runs only when
    /// debug output is enabled, so a hot path no longer builds a string that
    /// is thrown away.
    pub fn log_debug_with<F: FnOnce() -> String>(&self, message: F) {
        if self.debug_config.is_enabled {
            self.error_manager.log_debug_with(message);
        }
    }

    /// Lazy form of [`log_info`](Self::log_info).
    pub fn log_info_with<F: FnOnce() -> String>(&self, message: F) {
        if self.debug_config.is_enabled {
            self.error_manager
                .log_info_with(|| format!("[BinarySerialization] {}", message()));
        }
    }

    /// Lazy form of [`log_verbose`](Self::log_verbose).
    pub fn log_verbose_with<F: FnOnce() -> String>(&self, message: F) {
        if self.debug_config.is_verbose {
            self.error_manager
                .log_debug_with(|| format!("[BinarySerialization] {}", message()));
        }
    }
}

impl Default for BinarySerializationContext {
    fn default() -> Self {
        Self::new()
    }
}

/// Statistics collected during a serialization run.
#[derive(Debug, Clone)]
pub struct BinarySerializationStatistics {
    pub total_sections: usize,
    pub total_values: usize,
    pub total_bytes: usize,
    pub value_counts: HashMap<String, usize>,
    pub section_sizes: HashMap<String, usize>,
}

impl BinarySerializationStatistics {
    pub fn new() -> Self {
        BinarySerializationStatistics {
            total_sections: 0,
            total_values: 0,
            total_bytes: 0,
            value_counts: HashMap::new(),
            section_sizes: HashMap::new(),
        }
    }

    pub fn increment_value_count(&mut self, type_tag: ValueTypeTag) {
        let type_name = type_tag.name().to_string();
        *self.value_counts.entry(type_name).or_insert(0) += 1;
        self.total_values += 1;
    }

    pub fn record_section_size(&mut self, section_id: SectionId, size: usize) {
        self.section_sizes.insert(section_id.name().to_string(), size);
    }
}

impl Default for BinarySerializationStatistics {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for BinarySerializationStatistics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Statistics: Sections={}, Values={}, TotalBytes={}",
            self.total_sections, self.total_values, self.total_bytes
        )
    }
}

/// Statistics collected during a deserialization run.
#[derive(Debug, Clone)]
pub struct BinaryDeserializationStatistics {
    pub total_sections: usize,
    pub total_values: usize,
    pub total_bytes: usize,
    pub value_counts: HashMap<String, usize>,
}

impl BinaryDeserializationStatistics {
    pub fn new() -> Self {
        BinaryDeserializationStatistics {
            total_sections: 0,
            total_values: 0,
            total_bytes: 0,
            value_counts: HashMap::new(),
        }
    }

    pub fn increment_value_count(&mut self, type_tag: ValueTypeTag) {
        let type_name = type_tag.name().to_string();
        *self.value_counts.entry(type_name).or_insert(0) += 1;
        self.total_values += 1;
    }
}

impl Default for BinaryDeserializationStatistics {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for BinaryDeserializationStatistics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Statistics: Sections={}, Values={}, TotalBytes={}",
            self.total_sections, self.total_values, self.total_bytes
        )
    }
        }

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn read_exact_vec_reads_what_is_asked_at_every_length_around_the_reservation() {
        for length in [0usize, 1, 4095, 4096, 4097, 8192, 70_000] {
            let data: Vec<u8> = (0..length + 10).map(|i| (i % 251) as u8).collect();
            let mut cursor = Cursor::new(data.clone());
            let bytes = read_exact_vec(&mut cursor, length).expect("the data is long enough");
            assert_eq!(bytes, &data[..length], "length {length}");
            assert_eq!(cursor.position() as usize, length, "length {length}: it read past the length");
        }
    }

    #[test]
    fn read_exact_vec_fails_with_unexpected_eof_when_the_data_is_short() {
        for length in [1usize, 4096, 4097, 100_000] {
            let mut cursor = Cursor::new(vec![7u8; length - 1]);
            let error = read_exact_vec(&mut cursor, length).expect_err("one byte is missing");
            assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof, "length {length}");
            assert_eq!(error.to_string(), "failed to fill whole buffer", "length {length}");
        }
    }

    #[test]
    fn read_exact_vec_does_not_reserve_what_a_huge_length_claims() {
        // Half the address space: a buffer of that size cannot be allocated, so this only
        // returns, with an error, if the buffer grows with the ten bytes that are there.
        let mut cursor = Cursor::new(vec![1u8; 10]);
        let error = read_exact_vec(&mut cursor, usize::MAX / 2).expect_err("the data is short");
        assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn checked_length_rejects_only_negative_lengths() {
        let ctx = BinarySerializationContext::new();
        assert_eq!(ctx.checked_length(0, "name"), Ok(0));
        assert_eq!(ctx.checked_length(7, "name"), Ok(7));
        assert_eq!(ctx.checked_length(i32::MAX, "name"), Ok(i32::MAX as usize));
        for length in [-1, -7, i32::MIN] {
            let message = ctx.checked_length(length, "name").expect_err("a negative length");
            assert!(message.contains(&length.to_string()), "{message}");
            assert!(message.contains("name"), "{message}");
        }
    }

    #[test]
    fn checked_capacity_caps_at_the_reservation_and_rejects_negative_counts() {
        let ctx = BinarySerializationContext::new();
        assert_eq!(ctx.checked_capacity(0, "entry"), Ok(0));
        assert_eq!(ctx.checked_capacity(5, "entry"), Ok(5));
        assert_eq!(ctx.checked_capacity(MAX_PREALLOCATED_ELEMENTS as i32, "entry"), Ok(MAX_PREALLOCATED_ELEMENTS));
        assert_eq!(ctx.checked_capacity(MAX_PREALLOCATED_ELEMENTS as i32 + 1, "entry"), Ok(MAX_PREALLOCATED_ELEMENTS));
        assert_eq!(ctx.checked_capacity(i32::MAX, "entry"), Ok(MAX_PREALLOCATED_ELEMENTS));
        for count in [-1, -7, i32::MIN] {
            let message = ctx.checked_capacity(count, "entry").expect_err("a negative count");
            assert!(message.contains(&count.to_string()), "{message}");
            assert!(message.contains("entry"), "{message}");
        }
    }
}
