//! Namespaced extension metadata (`DocExt`, `ED5`, `EK2`, `EK6`, `EQ2`).
//!
//! Kept strictly free of plugin-runtime dependencies (`EINV2`). Only pure data types,
//! `EK2` namespace validation, canonical compact-RON `EK6` byte accounting, and RFC 4648
//! base64 encoding/decoding live here; private RON DTOs remain in `io.rs`.

use std::{borrow::Borrow, collections::BTreeMap, fmt, str::FromStr, sync::Arc};

use serde::Serialize;

use crate::{CommandError, ItemId};

/// Maximum distinct plugin namespaces allowed in a single document (`EK6`).
pub const MAX_EXT_NAMESPACES: usize = 32;

/// Maximum canonical compact-RON serialized bytes allowed for one plugin namespace (`EK6`: 256 KiB).
pub const MAX_EXT_NAMESPACE_BYTES: usize = 256 * 1024;

/// Maximum canonical compact-RON serialized bytes allowed across all `ext` namespaces in a
/// document (`EK6`: 1 MiB).
pub const MAX_EXT_TOTAL_BYTES: usize = 1024 * 1024;

const MIN_NAMESPACE_BYTES: usize = 3;
const MAX_NAMESPACE_BYTES: usize = 128;
const MIN_NAMESPACE_SEGMENTS: usize = 2;
const MAX_NAMESPACE_SEGMENTS: usize = 6;
const MAX_NAMESPACE_SEGMENT_BYTES: usize = 32;

/// Validated reverse-DNS plugin namespace identifier (`EK2`, `EK6`).
///
/// Grammar: `^[a-z][a-z0-9-]{0,31}(\.[a-z][a-z0-9-]{0,31}){1,5}$`, total length `3..=128`.
/// Note that `omnia.*` and `org.omnia.*` are valid grammar-wise (`is_reserved` reports them) so
/// documents carrying bundled/first-party extension blocks load and round-trip cleanly.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PluginNamespace(Arc<str>);

impl PluginNamespace {
    /// Returns `true` when `text` conforms to the canonical `EK2` reverse-DNS grammar.
    #[must_use]
    pub fn is_valid(text: &str) -> bool {
        if !(MIN_NAMESPACE_BYTES..=MAX_NAMESPACE_BYTES).contains(&text.len()) || !text.is_ascii() {
            return false;
        }
        let mut segment_count = 0usize;
        for segment in text.split('.') {
            segment_count += 1;
            if segment_count > MAX_NAMESPACE_SEGMENTS {
                return false;
            }
            let bytes = segment.as_bytes();
            if bytes.is_empty() || bytes.len() > MAX_NAMESPACE_SEGMENT_BYTES {
                return false;
            }
            if !bytes[0].is_ascii_lowercase() {
                return false;
            }
            if !bytes[1..]
                .iter()
                .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            {
                return false;
            }
        }
        segment_count >= MIN_NAMESPACE_SEGMENTS
    }

    /// Parses and validates an `EK2` plugin namespace identifier.
    pub fn parse(text: &str) -> Result<Self, CommandError> {
        if !Self::is_valid(text) {
            return Err(CommandError::InvalidPluginNamespace);
        }
        Ok(Self(Arc::from(text)))
    }

    /// Returns the validated namespace string.
    #[inline]
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns `true` when this namespace uses the reserved `omnia.*` or `org.omnia.*` prefix (`EK2`).
    #[inline]
    #[must_use]
    pub fn is_reserved(&self) -> bool {
        self.0.starts_with("omnia.") || self.0.starts_with("org.omnia.")
    }
}

impl FromStr for PluginNamespace {
    type Err = CommandError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl TryFrom<&str> for PluginNamespace {
    type Error = CommandError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl TryFrom<String> for PluginNamespace {
    type Error = CommandError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if !Self::is_valid(&value) {
            return Err(CommandError::InvalidPluginNamespace);
        }
        Ok(Self(Arc::from(value)))
    }
}

impl TryFrom<Arc<str>> for PluginNamespace {
    type Error = CommandError;

    fn try_from(value: Arc<str>) -> Result<Self, Self::Error> {
        if !Self::is_valid(&value) {
            return Err(CommandError::InvalidPluginNamespace);
        }
        Ok(Self(value))
    }
}

impl AsRef<str> for PluginNamespace {
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Borrow<str> for PluginNamespace {
    #[inline]
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for PluginNamespace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Opaque payload stored inside an [`ExtEntry`] (`EQ2`, `ED5`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ExtPayload {
    /// Plain UTF-8 text (JSON, TOML, or plugin-specific text), kept readable in RON diffs.
    Text(Arc<str>),
    /// Arbitrary binary bytes, encoded as canonical RFC 4648 base64 inside RON v4.
    Bytes(Arc<[u8]>),
}

impl ExtPayload {
    /// Raw payload byte length before RON escaping or base64 encoding.
    #[inline]
    #[must_use]
    pub fn byte_len(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::Bytes(bytes) => bytes.len(),
        }
    }

    /// Returns `true` when the payload carries zero bytes.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.byte_len() == 0
    }
}

/// One versioned opaque extension entry stored in [`DocExt`] (`EK6`, `ED5`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExtEntry {
    pub schema_version: u32,
    pub payload: ExtPayload,
}

/// Item target for an item-level [`ExtOp`] inside [`crate::Command::PluginPatch`] (`ED6`).
///
/// [`ExtTarget::Created`] resolves a single item newly created directly by `schematic_ops[op_index]`
/// (`Command::PlacePart`, `Command::AddLabel`, `Command::AddWires` producing exactly one net-new
/// wire outside the old spans of `ReplaceWires::removed` wires, or single-item `Command::Paste`).
/// `Command::Batch`, multi-item commands, fully absorbed/merged wires (whose `added` segments all
/// fall within replaced wires' old spans), and no-op commands are refused with
/// [`crate::CommandError::InvalidExtTarget`]. Note also that under `EINV12`, wire replacements
/// that retire a `WireId` (such as absorbed wires or follow-move wire re-routing) prune the
/// retired wire ID's `ext` and restore it on undo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExtTarget {
    /// Existing item currently live in the document (or surviving from earlier schematic ops).
    Existing(ItemId),
    /// Single item newly created by `schematic_ops[op_index]` within the same patch.
    Created { op_index: usize },
}

/// One extension mutation inside [`crate::Command::PluginPatch`] (`ED6`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtOp {
    /// Sets or replaces the namespace's document-level extension entry.
    SetDoc(ExtEntry),
    /// Removes the namespace's document-level extension entry (no-op if absent).
    RemoveDoc,
    /// Sets or replaces an item-level extension entry inside this namespace.
    SetItem { target: ExtTarget, entry: ExtEntry },
    /// Removes an item-level extension entry inside this namespace (no-op if absent).
    RemoveItem { target: ExtTarget },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StoredExtEntry {
    pub(crate) entry: ExtEntry,
    pub(crate) compact_ron_bytes: usize,
}

impl StoredExtEntry {
    pub(crate) fn new(entry: ExtEntry) -> Self {
        let compact_ron_bytes = entry_compact_ron_bytes(&entry);
        Self {
            entry,
            compact_ron_bytes,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NamespaceExt {
    pub(crate) doc: Option<StoredExtEntry>,
    pub(crate) items: BTreeMap<ItemId, StoredExtEntry>,
    pub(crate) items_bytes: usize,
}

impl NamespaceExt {
    pub(crate) fn is_empty(&self) -> bool {
        self.doc.is_none() && self.items.is_empty()
    }

    pub(crate) fn serialized_bytes(&self, ns: &PluginNamespace) -> usize {
        if self.is_empty() {
            return 0;
        }
        namespace_compact_ron_bytes(
            ns,
            self.doc.as_ref().map(|d| d.compact_ron_bytes),
            self.items.len(),
            self.items_bytes,
        )
    }

    fn set_or_remove_stored_doc(&mut self, entry: Option<StoredExtEntry>) -> Option<ExtEntry> {
        match entry {
            Some(new_entry) => self.doc.replace(new_entry).map(|old| old.entry),
            None => self.doc.take().map(|old| old.entry),
        }
    }

    fn set_or_remove_stored_item(
        &mut self,
        item: ItemId,
        entry: Option<StoredExtEntry>,
    ) -> Option<ExtEntry> {
        match entry {
            Some(stored) => {
                let new_item_bytes = item_entry_compact_ron_bytes(item, stored.compact_ron_bytes);
                match self.items.insert(item, stored) {
                    Some(old) => {
                        let old_item_bytes =
                            item_entry_compact_ron_bytes(item, old.compact_ron_bytes);
                        self.items_bytes = self.items_bytes - old_item_bytes + new_item_bytes;
                        Some(old.entry)
                    }
                    None => {
                        self.items_bytes = self.items_bytes.saturating_add(new_item_bytes);
                        None
                    }
                }
            }
            None => {
                let old = self.items.remove(&item)?;
                let old_item_bytes = item_entry_compact_ron_bytes(item, old.compact_ron_bytes);
                self.items_bytes -= old_item_bytes;
                Some(old.entry)
            }
        }
    }
}

/// Namespaced opaque document- and item-level plugin extension store (`ED5`, `EK6`).
///
/// Maintained in deterministic lexicographical `PluginNamespace` and `ItemId` order (`EINV9`).
/// Every empty namespace (`doc.is_none() && items.is_empty()`) is pruned automatically.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocExt {
    pub(crate) namespaces: BTreeMap<PluginNamespace, NamespaceExt>,
}

impl DocExt {
    /// Returns `true` when no plugin namespace holds any document or item entry.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.namespaces.is_empty()
    }

    /// Number of non-empty plugin namespaces stored in the document.
    #[inline]
    #[must_use]
    pub fn namespace_count(&self) -> usize {
        self.namespaces.len()
    }

    /// Canonical compact-RON serialized byte size of the entire `ext` map (`0` when empty, `EK6`).
    #[must_use]
    pub fn serialized_bytes(&self) -> usize {
        if self.namespaces.is_empty() {
            return 0;
        }
        let mut total = 2usize; // `{` and `}`
        for (i, (ns, block)) in self.namespaces.iter().enumerate() {
            if i > 0 {
                total = total.saturating_add(1); // `,`
            }
            total = total.saturating_add(block.serialized_bytes(ns));
        }
        total
    }

    /// Canonical compact-RON serialized byte size of namespace `ns` (`0` if absent, `EK6`).
    #[must_use]
    pub fn namespace_serialized_bytes(&self, ns: &str) -> usize {
        self.namespaces
            .get_key_value(ns)
            .map_or(0, |(key, block)| block.serialized_bytes(key))
    }

    /// Document-level extension entry for namespace `ns`, if present.
    #[must_use]
    pub fn doc_entry(&self, ns: &str) -> Option<&ExtEntry> {
        self.namespaces
            .get(ns)
            .and_then(|block| block.doc.as_ref().map(|stored| &stored.entry))
    }

    /// Item-level extension entry attached to `item` in namespace `ns`, if present.
    #[must_use]
    pub fn item_entry(&self, item: ItemId, ns: &str) -> Option<&ExtEntry> {
        self.namespaces
            .get(ns)
            .and_then(|block| block.items.get(&item).map(|stored| &stored.entry))
    }

    /// Non-empty namespaces in deterministic sorted order (`EINV9`).
    pub fn namespaces(&self) -> impl Iterator<Item = &str> {
        self.namespaces.keys().map(PluginNamespace::as_str)
    }

    /// All item-level entries within `ns` in deterministic ascending [`ItemId`] order (`EINV9`).
    pub fn item_entries(&self, ns: &str) -> impl Iterator<Item = (ItemId, &ExtEntry)> {
        self.namespaces
            .get(ns)
            .into_iter()
            .flat_map(|block| block.items.iter().map(|(&id, s)| (id, &s.entry)))
    }

    /// All `(namespace, entry)` pairs attached to `item` in deterministic sorted order.
    pub fn item_namespaces(&self, item: ItemId) -> impl Iterator<Item = (&str, &ExtEntry)> {
        self.namespaces.iter().filter_map(move |(ns, block)| {
            block
                .items
                .get(&item)
                .map(|stored| (ns.as_str(), &stored.entry))
        })
    }

    pub(crate) fn has_item(&self, item: ItemId) -> bool {
        self.namespaces
            .values()
            .any(|block| block.items.contains_key(&item))
    }

    pub(crate) fn set_or_remove_doc(
        &mut self,
        ns: &PluginNamespace,
        entry: Option<ExtEntry>,
    ) -> Option<ExtEntry> {
        self.set_or_remove_stored_doc(ns, entry.map(StoredExtEntry::new))
    }

    pub(crate) fn set_or_remove_stored_doc(
        &mut self,
        ns: &PluginNamespace,
        entry: Option<StoredExtEntry>,
    ) -> Option<ExtEntry> {
        match entry {
            Some(new_entry) => {
                if let Some(block) = self.namespaces.get_mut(ns) {
                    block.set_or_remove_stored_doc(Some(new_entry))
                } else {
                    let mut block = NamespaceExt::default();
                    let old = block.set_or_remove_stored_doc(Some(new_entry));
                    self.namespaces.insert(ns.clone(), block);
                    old
                }
            }
            None => {
                let block = self.namespaces.get_mut(ns)?;
                let old = block.set_or_remove_stored_doc(None);
                if block.is_empty() {
                    self.namespaces.remove(ns);
                }
                old
            }
        }
    }

    pub(crate) fn set_or_remove_item(
        &mut self,
        ns: &PluginNamespace,
        item: ItemId,
        entry: Option<ExtEntry>,
    ) -> Option<ExtEntry> {
        self.set_or_remove_stored_item(ns, item, entry.map(StoredExtEntry::new))
    }

    pub(crate) fn set_or_remove_stored_item(
        &mut self,
        ns: &PluginNamespace,
        item: ItemId,
        entry: Option<StoredExtEntry>,
    ) -> Option<ExtEntry> {
        match entry {
            Some(new_entry) => {
                if let Some(block) = self.namespaces.get_mut(ns) {
                    block.set_or_remove_stored_item(item, Some(new_entry))
                } else {
                    let mut block = NamespaceExt::default();
                    let old = block.set_or_remove_stored_item(item, Some(new_entry));
                    self.namespaces.insert(ns.clone(), block);
                    old
                }
            }
            None => {
                let block = self.namespaces.get_mut(ns)?;
                let old = block.set_or_remove_stored_item(item, None);
                if block.is_empty() {
                    self.namespaces.remove(ns);
                }
                old
            }
        }
    }

    /// Removes and returns every namespace entry attached to `item` in sorted namespace order
    /// (`EINV12`). Returns fast in O(1) when the document carries no `ext` blocks.
    pub(crate) fn take_item(&mut self, item: ItemId) -> Vec<(PluginNamespace, ExtEntry)> {
        if self.namespaces.is_empty() {
            return Vec::new();
        }
        let mut removed = Vec::new();
        let mut empty_keys = Vec::new();
        for (ns, block) in &mut self.namespaces {
            if let Some(old) = block.set_or_remove_stored_item(item, None) {
                removed.push((ns.clone(), old));
                if block.is_empty() {
                    empty_keys.push(ns.clone());
                }
            }
        }
        for key in empty_keys {
            self.namespaces.remove(&key);
        }
        removed
    }

    /// Restores previously pruned item-level extension entries (`EINV12`).
    pub(crate) fn restore_item(&mut self, item: ItemId, entries: Vec<(PluginNamespace, ExtEntry)>) {
        for (ns, entry) in entries {
            let prev = self.set_or_remove_item(&ns, item, Some(entry));
            debug_assert!(
                prev.is_none(),
                "undo restore of item ext must target absent entry"
            );
        }
    }

    /// Validates all `EK6` caps against the current state of `self`.
    pub(crate) fn check_limits(&self) -> Result<(), CommandError> {
        if self.namespaces.len() > MAX_EXT_NAMESPACES {
            return Err(CommandError::ExtLimitExceeded);
        }
        let mut total = 2usize;
        for (i, (ns, block)) in self.namespaces.iter().enumerate() {
            if block.is_empty() {
                continue;
            }
            let ns_bytes = block.serialized_bytes(ns);
            if ns_bytes > MAX_EXT_NAMESPACE_BYTES {
                return Err(CommandError::ExtLimitExceeded);
            }
            if i > 0 {
                total = total.saturating_add(1);
            }
            total = total.saturating_add(ns_bytes);
            if total > MAX_EXT_TOTAL_BYTES {
                return Err(CommandError::ExtLimitExceeded);
            }
        }
        Ok(())
    }

    /// Inserts one already-validated namespace block during `Doc::load` (v4), rejecting empty
    /// blocks and enforcing all `EK6` limits before exceeding caps.
    pub(crate) fn insert_loaded_namespace(
        &mut self,
        ns: PluginNamespace,
        doc: Option<ExtEntry>,
        items: Vec<(ItemId, ExtEntry)>,
    ) -> Result<(), &'static str> {
        if doc.is_none() && items.is_empty() {
            return Err("empty plugin namespace block");
        }
        if self.namespaces.contains_key(&ns) {
            return Err("duplicate plugin namespace");
        }
        if self.namespaces.len() >= MAX_EXT_NAMESPACES {
            return Err("ext exceeds EK6 maximum of 32 namespaces");
        }
        let mut block = NamespaceExt::default();
        if let Some(doc_entry) = doc {
            let stored = StoredExtEntry::new(doc_entry);
            if stored.compact_ron_bytes > MAX_EXT_NAMESPACE_BYTES {
                return Err("ext namespace exceeds EK6 256 KiB cap");
            }
            block.doc = Some(stored);
        }
        for (item, item_entry) in items {
            let stored = StoredExtEntry::new(item_entry);
            if stored.compact_ron_bytes > MAX_EXT_NAMESPACE_BYTES {
                return Err("ext namespace exceeds EK6 256 KiB cap");
            }
            if block
                .set_or_remove_stored_item(item, Some(stored))
                .is_some()
            {
                return Err("duplicate item id in plugin namespace");
            }
            if block.serialized_bytes(&ns) > MAX_EXT_NAMESPACE_BYTES {
                return Err("ext namespace exceeds EK6 256 KiB cap");
            }
        }
        let ns_bytes = block.serialized_bytes(&ns);
        if ns_bytes > MAX_EXT_NAMESPACE_BYTES {
            return Err("ext namespace exceeds EK6 256 KiB cap");
        }
        let current_total = self.serialized_bytes();
        let next_total = if current_total == 0 {
            2usize.saturating_add(ns_bytes)
        } else {
            current_total.saturating_add(1).saturating_add(ns_bytes)
        };
        if next_total > MAX_EXT_TOTAL_BYTES {
            return Err("document ext exceeds EK6 1 MiB cap");
        }
        self.namespaces.insert(ns, block);
        Ok(())
    }

    pub(crate) fn estimated_pretty_ron_bytes(&self) -> usize {
        if self.namespaces.is_empty() {
            return 0;
        }
        self.serialized_bytes()
            .saturating_mul(2)
            .saturating_add(128)
    }
}

struct CountingWrite(usize);

impl fmt::Write for CountingWrite {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0 = self.0.saturating_add(s.len());
        Ok(())
    }
}

#[inline]
fn decimal_digits_u32(n: u32) -> usize {
    if n == 0 { 1 } else { (n.ilog10() as usize) + 1 }
}

/// Base64 character length for `raw_len` input bytes under padded RFC 4648 encoding.
#[inline]
pub(crate) fn base64_encoded_len(raw_len: usize) -> usize {
    raw_len.div_ceil(3).saturating_mul(4)
}

/// Exact compact RON byte length of `ExtEntryRecord { schema_version, payload }` (`EK6`).
pub(crate) fn entry_compact_ron_bytes(entry: &ExtEntry) -> usize {
    let ver_digits = decimal_digits_u32(entry.schema_version);
    match &entry.payload {
        ExtPayload::Bytes(bytes) => {
            // "(schema_version:" + <digits> + ",payload:Bytes(\"" + <base64> + "\"))"
            16usize
                .saturating_add(ver_digits)
                .saturating_add(16)
                .saturating_add(base64_encoded_len(bytes.len()))
                .saturating_add(3)
        }
        ExtPayload::Text(text) => {
            let mut counter = CountingWrite(0);
            let mut ser = ron::ser::Serializer::new(&mut counter, None)
                .expect("CountingWrite serializer init is infallible");
            text.as_ref()
                .serialize(&mut ser)
                .expect("CountingWrite RON string serialization is infallible");
            // "(schema_version:" + <digits> + ",payload:Text(" + <quoted ron string> + "))"
            16usize
                .saturating_add(ver_digits)
                .saturating_add(14)
                .saturating_add(counter.0)
                .saturating_add(2)
        }
    }
}

#[inline]
fn item_id_compact_ron_len(item: ItemId) -> usize {
    match item {
        ItemId::Part(id) => 6 + decimal_digits_u32(id.0),
        ItemId::Wire(id) => 6 + decimal_digits_u32(id.0),
        ItemId::Label(id) => 7 + decimal_digits_u32(id.0),
    }
}

#[inline]
pub(crate) fn item_entry_compact_ron_bytes(item: ItemId, entry_bytes: usize) -> usize {
    item_id_compact_ron_len(item)
        .saturating_add(1) // ':'
        .saturating_add(entry_bytes)
}

pub(crate) fn namespace_compact_ron_bytes(
    ns: &PluginNamespace,
    doc_bytes: Option<usize>,
    item_count: usize,
    items_bytes: usize,
) -> usize {
    let key_bytes = ns.as_str().len().saturating_add(2); // `"ns"`
    let doc_field = match doc_bytes {
        Some(b) => 6usize.saturating_add(b), // `Some(...)`
        None => 4,                           // `None`
    };
    let items_map = 2usize
        .saturating_add(items_bytes)
        .saturating_add(item_count.saturating_sub(1)); // `{...,...}`
    key_bytes
        .saturating_add(6) // `:(doc:`
        .saturating_add(doc_field)
        .saturating_add(7) // `,items:`
        .saturating_add(items_map)
        .saturating_add(1) // `)`
}

const BASE64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encodes `bytes` using canonical padded RFC 4648 base64 (`EQ2`).
pub(crate) fn encode_base64(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(base64_encoded_len(bytes.len()));
    let (chunks, remainder) = bytes.as_chunks::<3>();
    for chunk in chunks {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
        out.push(BASE64_TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(BASE64_TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(BASE64_TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(BASE64_TABLE[(n & 0x3f) as usize] as char);
    }
    match remainder {
        [a] => {
            let n = (*a as u32) << 16;
            out.push(BASE64_TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(BASE64_TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        }
        [a, b] => {
            let n = ((*a as u32) << 16) | ((*b as u32) << 8);
            out.push(BASE64_TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(BASE64_TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push(BASE64_TABLE[((n >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

#[inline]
const fn decode_base64_sextet(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Decodes strict canonical padded RFC 4648 base64 (`EQ2`), checking `max_decoded_bytes`
/// before allocating and rejecting non-canonical trailing pad bits (RFC 4648 §3.5), unpadded
/// strings, whitespace, and non-alphabet characters.
pub(crate) fn decode_base64(text: &str, max_decoded_bytes: usize) -> Result<Vec<u8>, &'static str> {
    let raw = text.as_bytes();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    if !raw.len().is_multiple_of(4) {
        return Err("invalid base64 length");
    }
    let pad = if raw.ends_with(b"==") {
        2usize
    } else if raw.ends_with(b"=") {
        1usize
    } else {
        0usize
    };
    let decoded_len = (raw.len() / 4) * 3 - pad;
    if decoded_len > max_decoded_bytes {
        return Err("base64 payload exceeds EK6 limit");
    }

    let mut out = Vec::with_capacity(decoded_len);
    let last_chunk_start = raw.len() - 4;
    for chunk in raw[..last_chunk_start].as_chunks::<4>().0 {
        let a = decode_base64_sextet(chunk[0]).ok_or("invalid base64 character")?;
        let b = decode_base64_sextet(chunk[1]).ok_or("invalid base64 character")?;
        let c = decode_base64_sextet(chunk[2]).ok_or("invalid base64 character")?;
        let d = decode_base64_sextet(chunk[3]).ok_or("invalid base64 character")?;
        out.push((a << 2) | (b >> 4));
        out.push((b << 4) | (c >> 2));
        out.push((c << 6) | d);
    }

    let last = &raw[last_chunk_start..];
    match pad {
        0 => {
            let a = decode_base64_sextet(last[0]).ok_or("invalid base64 character")?;
            let b = decode_base64_sextet(last[1]).ok_or("invalid base64 character")?;
            let c = decode_base64_sextet(last[2]).ok_or("invalid base64 character")?;
            let d = decode_base64_sextet(last[3]).ok_or("invalid base64 character")?;
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
            out.push((c << 6) | d);
        }
        1 => {
            let a = decode_base64_sextet(last[0]).ok_or("invalid base64 character")?;
            let b = decode_base64_sextet(last[1]).ok_or("invalid base64 character")?;
            let c = decode_base64_sextet(last[2]).ok_or("invalid base64 character")?;
            if (c & 0x03) != 0 {
                return Err("non-canonical base64 padding bits");
            }
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
        }
        2 => {
            let a = decode_base64_sextet(last[0]).ok_or("invalid base64 character")?;
            let b = decode_base64_sextet(last[1]).ok_or("invalid base64 character")?;
            if (b & 0x0f) != 0 {
                return Err("non-canonical base64 padding bits");
            }
            out.push((a << 2) | (b >> 4));
        }
        _ => unreachable!(),
    }
    Ok(out)
}
