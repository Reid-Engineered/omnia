//! Chunked copy-on-write snapshots of [`Circuit`] for background jobs (`A3`) and app mode (`A4`)
//! (context-plan.md section 11.3, `C5.1`, `CINV6`).
//!
//! Each column of a [`CircuitSnapshot`] is stored in fixed [`SNAPSHOT_CHUNK_ROWS`] (`4,096`-row)
//! chunks behind [`Arc`]. Snapshots are published lazily on the first reader request after the
//! circuit's revision (or lineage / build) moves, replacing only dirty chunks and pointer-sharing
//! every clean chunk via [`Arc::clone`].
//!
//! Publishing never runs inside `Doc::apply` or [`Circuit::update`], so the edit path keeps its
//! warm zero-allocation proof (`CINV6`). A published [`CircuitSnapshot`] is immutable,
//! `Send + Sync`, and cheaply cloneable; every point query that returns a handle (such as
//! [`CircuitSnapshot::net_of_pin`] and [`CircuitSnapshot::net_by_key`]) echoes the snapshot's own
//! revision.

use std::{
    iter::FusedIterator,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

use omnia_doc::{Change, Doc, DocLineage, LabelId, NetId, PartId, Pt, Rect, SymbolId};
use omnia_symbols::SymbolLibrary;

use crate::{
    bindings::Stale,
    graph::{
        Circuit, CsrRange, EvidenceTier, GroundEvidence, NameIndex, NetFlags, NetIdMap, NetKind,
        NetRef, NetRow, PartRow, PinRole, PinRow, ROW_NONE, SymbolClass,
    },
    intern::{IndexTable, Interner, StrId},
    keys::CircuitKey,
    view::findings::{FindingItem, FindingTierCounts},
};

/// Number of column rows per `Arc`-shared chunk (context-plan.md section 11.3).
pub const SNAPSHOT_CHUNK_ROWS: usize = 4_096;
const CHUNK_SHIFT: usize = 12;
const CHUNK_MASK: usize = SNAPSHOT_CHUNK_ROWS - 1;

const _: () = assert!((1usize << CHUNK_SHIFT) == SNAPSHOT_CHUNK_ROWS);

/// Fixed-chunk (`4,096`-row) copy-on-write column backed by `Arc<[T]>` slices (section 11.3).
///
/// Unmodified chunks are shared by pointer across published revisions; only chunks whose rows
/// differ from the previously published snapshot allocate a new `Arc<[T]>`.
#[derive(Debug)]
pub struct ChunkedColumn<T> {
    chunks: Option<Arc<[Arc<[T]>]>>,
    len: usize,
}

impl<T> Clone for ChunkedColumn<T> {
    #[inline]
    fn clone(&self) -> Self {
        Self {
            chunks: self.chunks.clone(),
            len: self.len,
        }
    }
}

impl<T> Default for ChunkedColumn<T> {
    #[inline]
    fn default() -> Self {
        Self::empty()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ColumnPublishStats {
    total_chunks: usize,
    reused_chunks: usize,
    replaced_chunks: usize,
    unchanged: bool,
}

impl<T> ChunkedColumn<T> {
    /// Creates an empty column without allocating.
    #[inline]
    pub const fn empty() -> Self {
        Self {
            chunks: None,
            len: 0,
        }
    }

    /// Total number of rows in this column.
    #[inline]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if the column holds zero rows.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Number of `4,096`-row chunks backing this column.
    #[inline]
    pub fn chunk_count(&self) -> usize {
        self.chunks.as_ref().map_or(0, |c| c.len())
    }

    #[inline]
    fn chunk_arc(&self, chunk_idx: usize) -> Option<&Arc<[T]>> {
        self.chunks.as_ref()?.get(chunk_idx)
    }

    /// Returns the slice for `chunk_idx`, if present.
    #[inline]
    pub fn chunk(&self, chunk_idx: usize) -> Option<&[T]> {
        self.chunk_arc(chunk_idx).map(Arc::as_ref)
    }

    /// Returns the element at `index`, or `None` if out of bounds.
    #[inline]
    pub fn get(&self, index: usize) -> Option<&T> {
        if index >= self.len {
            return None;
        }
        let chunks = self.chunks.as_ref()?;
        Some(&chunks[index >> CHUNK_SHIFT][index & CHUNK_MASK])
    }

    /// Returns a borrowed range view over `start..start + len`.
    ///
    /// # Panics
    ///
    /// Panics if `start + len` overflows or exceeds `self.len()`.
    #[inline]
    pub fn slice(&self, start: usize, len: usize) -> ChunkedSlice<'_, T> {
        assert!(
            start.checked_add(len).is_some_and(|end| end <= self.len),
            "ChunkedColumn::slice range {start}..+{len} out of bounds for len {}",
            self.len
        );
        ChunkedSlice {
            col: self,
            start,
            len,
        }
    }

    /// Returns a borrowed view over the entire column.
    #[inline]
    pub fn all(&self) -> ChunkedSlice<'_, T> {
        ChunkedSlice {
            col: self,
            start: 0,
            len: self.len,
        }
    }

    /// Counts `(shared_chunks, total_chunks)` comparing each chunk in `self` against the same
    /// chunk index in `other` by [`Arc::ptr_eq`].
    pub fn shared_chunks_with(&self, other: &Self) -> (usize, usize) {
        let Some(a) = self.chunks.as_ref() else {
            return (0, 0);
        };
        let total = a.len();
        let Some(b) = other.chunks.as_ref() else {
            return (0, total);
        };
        let shared = a
            .iter()
            .zip(b.iter())
            .filter(|(x, y)| Arc::ptr_eq(x, y))
            .count();
        (shared, total)
    }
}

impl<T: Clone + PartialEq> ChunkedColumn<T> {
    /// Builds a [`ChunkedColumn`] from `src`, sharing any `4,096`-row chunk that matches `prev`
    /// by pointer and allocating only for dirty chunks.
    fn publish(prev: Option<&Self>, src: &[T]) -> (Self, ColumnPublishStats) {
        if src.is_empty() {
            return (
                Self::empty(),
                ColumnPublishStats {
                    total_chunks: 0,
                    reused_chunks: 0,
                    replaced_chunks: 0,
                    unchanged: prev.is_some_and(Self::is_empty),
                },
            );
        }

        let num_chunks = src.len().div_ceil(SNAPSHOT_CHUNK_ROWS);
        if let Some(prev_col) = prev
            && prev_col.len == src.len()
            && let Some(prev_chunks) = prev_col.chunks.as_ref()
            && prev_chunks.len() == num_chunks
        {
            let mut all_equal = true;
            for (chunk_idx, slice) in src.chunks(SNAPSHOT_CHUNK_ROWS).enumerate() {
                if prev_chunks[chunk_idx].as_ref() != slice {
                    all_equal = false;
                    break;
                }
            }
            if all_equal {
                return (
                    Self {
                        chunks: Some(Arc::clone(prev_chunks)),
                        len: src.len(),
                    },
                    ColumnPublishStats {
                        total_chunks: num_chunks,
                        reused_chunks: num_chunks,
                        replaced_chunks: 0,
                        unchanged: true,
                    },
                );
            }
        }

        let mut chunks = Vec::with_capacity(num_chunks);
        let mut reused_chunks = 0usize;
        let mut replaced_chunks = 0usize;
        for (chunk_idx, slice) in src.chunks(SNAPSHOT_CHUNK_ROWS).enumerate() {
            if let Some(prev_arc) = prev.and_then(|p| p.chunk_arc(chunk_idx))
                && prev_arc.as_ref() == slice
            {
                chunks.push(Arc::clone(prev_arc));
                reused_chunks += 1;
            } else {
                chunks.push(Arc::<[T]>::from(slice));
                replaced_chunks += 1;
            }
        }

        (
            Self {
                chunks: Some(Arc::from(chunks)),
                len: src.len(),
            },
            ColumnPublishStats {
                total_chunks: num_chunks,
                reused_chunks,
                replaced_chunks,
                unchanged: false,
            },
        )
    }
}

/// Borrowed view over a contiguous logical range inside a [`ChunkedColumn`].
///
/// Ranges that fall inside one `4,096`-row chunk expose a zero-copy slice via
/// [`ChunkedSlice::as_contiguous`]; ranges that straddle a chunk boundary iterate seamlessly
/// across chunks with zero allocation.
#[derive(Debug)]
pub struct ChunkedSlice<'a, T> {
    col: &'a ChunkedColumn<T>,
    start: usize,
    len: usize,
}

impl<T> Clone for ChunkedSlice<'_, T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for ChunkedSlice<'_, T> {}

impl<'a, T> ChunkedSlice<'a, T> {
    /// Number of elements in this view.
    #[inline]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if this view contains zero elements.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the element at `index` within this view, or `None` if out of bounds.
    #[inline]
    pub fn get(&self, index: usize) -> Option<&'a T> {
        if index >= self.len {
            return None;
        }
        self.col.get(self.start + index)
    }

    /// Returns the first element, if non-empty.
    #[inline]
    pub fn first(&self) -> Option<&'a T> {
        self.get(0)
    }

    /// Returns the last element, if non-empty.
    #[inline]
    pub fn last(&self) -> Option<&'a T> {
        self.len.checked_sub(1).and_then(|i| self.get(i))
    }

    /// Returns a contiguous slice when this range is empty or lies entirely inside one chunk.
    #[inline]
    pub fn as_contiguous(&self) -> Option<&'a [T]> {
        if self.len == 0 {
            return Some(&[]);
        }
        let end = self.start + self.len - 1;
        let start_chunk = self.start >> CHUNK_SHIFT;
        let end_chunk = end >> CHUNK_SHIFT;
        if start_chunk != end_chunk {
            return None;
        }
        let chunk = self.col.chunk(start_chunk)?;
        let off = self.start & CHUNK_MASK;
        Some(&chunk[off..off + self.len])
    }

    /// Iterates elements in logical order.
    #[inline]
    pub fn iter(&self) -> ChunkedSliceIter<'a, T> {
        ChunkedSliceIter {
            col: self.col,
            front: self.start,
            back: self.start + self.len,
        }
    }

    /// Materialises the elements of this view into a `Vec`.
    pub fn to_vec(&self) -> Vec<T>
    where
        T: Clone,
    {
        if let Some(slice) = self.as_contiguous() {
            return slice.to_vec();
        }
        let mut out = Vec::with_capacity(self.len);
        out.extend(self.iter().cloned());
        out
    }
}

impl<'a, T> IntoIterator for ChunkedSlice<'a, T> {
    type Item = &'a T;
    type IntoIter = ChunkedSliceIter<'a, T>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<T: PartialEq> PartialEq<[T]> for ChunkedSlice<'_, T> {
    fn eq(&self, other: &[T]) -> bool {
        if self.len != other.len() {
            return false;
        }
        if let Some(slice) = self.as_contiguous() {
            return slice == other;
        }
        self.iter().zip(other.iter()).all(|(a, b)| a == b)
    }
}

impl<T: PartialEq> PartialEq<&[T]> for ChunkedSlice<'_, T> {
    #[inline]
    fn eq(&self, other: &&[T]) -> bool {
        *self == **other
    }
}

impl<T: PartialEq> PartialEq<Vec<T>> for ChunkedSlice<'_, T> {
    #[inline]
    fn eq(&self, other: &Vec<T>) -> bool {
        *self == other.as_slice()
    }
}

/// Exact-size, double-ended iterator over a [`ChunkedSlice`].
#[derive(Debug)]
pub struct ChunkedSliceIter<'a, T> {
    col: &'a ChunkedColumn<T>,
    front: usize,
    back: usize,
}

impl<T> Clone for ChunkedSliceIter<'_, T> {
    #[inline]
    fn clone(&self) -> Self {
        Self {
            col: self.col,
            front: self.front,
            back: self.back,
        }
    }
}

impl<'a, T> Iterator for ChunkedSliceIter<'a, T> {
    type Item = &'a T;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.front >= self.back {
            return None;
        }
        let idx = self.front;
        self.front += 1;
        self.col.get(idx)
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self.back.saturating_sub(self.front);
        (rem, Some(rem))
    }
}

impl<T> DoubleEndedIterator for ChunkedSliceIter<'_, T> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.front >= self.back {
            return None;
        }
        self.back -= 1;
        self.col.get(self.back)
    }
}

impl<T> ExactSizeIterator for ChunkedSliceIter<'_, T> {
    #[inline]
    fn len(&self) -> usize {
        self.back.saturating_sub(self.front)
    }
}

impl<T> FusedIterator for ChunkedSliceIter<'_, T> {}

/// Summary of the most recent [`SnapshotPublisher::publish`] / [`SnapshotReader::snapshot`] call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PublishStats {
    /// `true` if a new snapshot was published; `false` if the cached snapshot was reused.
    pub published: bool,
    /// Total number of `4,096`-row chunks across all columns of the returned snapshot.
    pub total_chunks: usize,
    /// Number of chunks pointer-shared from the previous snapshot.
    pub reused_chunks: usize,
    /// Number of dirty chunks freshly allocated for this snapshot.
    pub replaced_chunks: usize,
    /// `true` if the interner `Arc` was pointer-shared from the previous snapshot.
    pub reused_interner: bool,
}

/// Summary of pointer-level chunk sharing between two [`CircuitSnapshot`]s.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChunkSharing {
    /// Number of chunks in the receiver that share an `Arc` pointer with the other snapshot.
    pub shared_chunks: usize,
    /// Total number of chunks in the receiver across all columns.
    pub total_chunks: usize,
}

#[derive(Debug)]
struct SnapshotInner {
    lineage: DocLineage,
    revision: u64,
    build_id: u64,
    interner: Arc<Interner>,

    // ---- Part columns (4,096-row chunks) ----
    part_id_to_row: ChunkedColumn<u32>,
    part_rows_ordered: ChunkedColumn<PartRow>,
    part_ids: ChunkedColumn<PartId>,
    part_designators: ChunkedColumn<StrId>,
    part_values: ChunkedColumn<StrId>,
    part_symbols: ChunkedColumn<SymbolId>,
    part_symbol_classes: ChunkedColumn<SymbolClass>,
    part_pin_ranges: ChunkedColumn<CsrRange>,
    part_bodies: ChunkedColumn<Rect>,

    // ---- Pin columns (4,096-row chunks) ----
    live_pin_count: usize,
    pin_part_rows: ChunkedColumn<PartRow>,
    pin_indices: ChunkedColumn<u32>,
    pin_numbers: ChunkedColumn<Option<StrId>>,
    pin_names: ChunkedColumn<Option<StrId>>,
    pin_roles: ChunkedColumn<PinRole>,
    pin_nets: ChunkedColumn<NetRow>,
    pin_positions: ChunkedColumn<Pt>,

    // ---- Label reverse lookup ----
    label_id_to_net: ChunkedColumn<u32>,

    // ---- Net columns (4,096-row chunks) ----
    net_rows_ordered: ChunkedColumn<NetRow>,
    net_live: ChunkedColumn<bool>,
    net_ids: ChunkedColumn<NetId>,
    net_keys: ChunkedColumn<CircuitKey>,
    net_display_names: ChunkedColumn<StrId>,
    net_kinds: ChunkedColumn<NetKind>,
    net_kind_evidence: ChunkedColumn<EvidenceTier>,
    net_flags: ChunkedColumn<NetFlags>,
    net_changed_at: ChunkedColumn<u64>,

    // ---- CSR membership & metadata columns (4,096-row chunks) ----
    net_pin_ranges: ChunkedColumn<CsrRange>,
    csr_pin_rows: ChunkedColumn<PinRow>,
    csr_pin_refs: ChunkedColumn<(PartId, u32)>,

    net_label_ranges: ChunkedColumn<CsrRange>,
    csr_labels: ChunkedColumn<LabelId>,

    net_candidate_ranges: ChunkedColumn<CsrRange>,
    csr_candidates: ChunkedColumn<StrId>,

    net_ground_ranges: ChunkedColumn<CsrRange>,
    csr_ground: ChunkedColumn<GroundEvidence>,

    // ---- Findings columns (4,096-row chunks) ----
    tier0_findings: ChunkedColumn<FindingItem>,
    tier1_findings: ChunkedColumn<FindingItem>,
    all_findings: ChunkedColumn<FindingItem>,
    finding_tier_counts: FindingTierCounts,

    // ---- Shared point-query indexes (non-iterable: CINV10) ----
    net_id_to_row: Arc<NetIdMap>,
    key_to_net: Arc<IndexTable>,
    name_to_nets: Arc<NameIndex>,
}

impl SnapshotInner {
    fn total_chunks(&self) -> usize {
        self.part_id_to_row.chunk_count()
            + self.part_rows_ordered.chunk_count()
            + self.part_ids.chunk_count()
            + self.part_designators.chunk_count()
            + self.part_values.chunk_count()
            + self.part_symbols.chunk_count()
            + self.part_symbol_classes.chunk_count()
            + self.part_pin_ranges.chunk_count()
            + self.part_bodies.chunk_count()
            + self.pin_part_rows.chunk_count()
            + self.pin_indices.chunk_count()
            + self.pin_numbers.chunk_count()
            + self.pin_names.chunk_count()
            + self.pin_roles.chunk_count()
            + self.pin_nets.chunk_count()
            + self.pin_positions.chunk_count()
            + self.label_id_to_net.chunk_count()
            + self.net_rows_ordered.chunk_count()
            + self.net_live.chunk_count()
            + self.net_ids.chunk_count()
            + self.net_keys.chunk_count()
            + self.net_display_names.chunk_count()
            + self.net_kinds.chunk_count()
            + self.net_kind_evidence.chunk_count()
            + self.net_flags.chunk_count()
            + self.net_changed_at.chunk_count()
            + self.net_pin_ranges.chunk_count()
            + self.csr_pin_rows.chunk_count()
            + self.csr_pin_refs.chunk_count()
            + self.net_label_ranges.chunk_count()
            + self.csr_labels.chunk_count()
            + self.net_candidate_ranges.chunk_count()
            + self.csr_candidates.chunk_count()
            + self.net_ground_ranges.chunk_count()
            + self.csr_ground.chunk_count()
            + self.tier0_findings.chunk_count()
            + self.tier1_findings.chunk_count()
            + self.all_findings.chunk_count()
    }

    fn chunk_sharing_with(&self, other: &Self) -> ChunkSharing {
        let pairs = [
            self.part_id_to_row
                .shared_chunks_with(&other.part_id_to_row),
            self.part_rows_ordered
                .shared_chunks_with(&other.part_rows_ordered),
            self.part_ids.shared_chunks_with(&other.part_ids),
            self.part_designators
                .shared_chunks_with(&other.part_designators),
            self.part_values.shared_chunks_with(&other.part_values),
            self.part_symbols.shared_chunks_with(&other.part_symbols),
            self.part_symbol_classes
                .shared_chunks_with(&other.part_symbol_classes),
            self.part_pin_ranges
                .shared_chunks_with(&other.part_pin_ranges),
            self.part_bodies.shared_chunks_with(&other.part_bodies),
            self.pin_part_rows.shared_chunks_with(&other.pin_part_rows),
            self.pin_indices.shared_chunks_with(&other.pin_indices),
            self.pin_numbers.shared_chunks_with(&other.pin_numbers),
            self.pin_names.shared_chunks_with(&other.pin_names),
            self.pin_roles.shared_chunks_with(&other.pin_roles),
            self.pin_nets.shared_chunks_with(&other.pin_nets),
            self.pin_positions.shared_chunks_with(&other.pin_positions),
            self.label_id_to_net
                .shared_chunks_with(&other.label_id_to_net),
            self.net_rows_ordered
                .shared_chunks_with(&other.net_rows_ordered),
            self.net_live.shared_chunks_with(&other.net_live),
            self.net_ids.shared_chunks_with(&other.net_ids),
            self.net_keys.shared_chunks_with(&other.net_keys),
            self.net_display_names
                .shared_chunks_with(&other.net_display_names),
            self.net_kinds.shared_chunks_with(&other.net_kinds),
            self.net_kind_evidence
                .shared_chunks_with(&other.net_kind_evidence),
            self.net_flags.shared_chunks_with(&other.net_flags),
            self.net_changed_at
                .shared_chunks_with(&other.net_changed_at),
            self.net_pin_ranges
                .shared_chunks_with(&other.net_pin_ranges),
            self.csr_pin_rows.shared_chunks_with(&other.csr_pin_rows),
            self.csr_pin_refs.shared_chunks_with(&other.csr_pin_refs),
            self.net_label_ranges
                .shared_chunks_with(&other.net_label_ranges),
            self.csr_labels.shared_chunks_with(&other.csr_labels),
            self.net_candidate_ranges
                .shared_chunks_with(&other.net_candidate_ranges),
            self.csr_candidates
                .shared_chunks_with(&other.csr_candidates),
            self.net_ground_ranges
                .shared_chunks_with(&other.net_ground_ranges),
            self.csr_ground.shared_chunks_with(&other.csr_ground),
            self.tier0_findings
                .shared_chunks_with(&other.tier0_findings),
            self.tier1_findings
                .shared_chunks_with(&other.tier1_findings),
            self.all_findings.shared_chunks_with(&other.all_findings),
        ];
        let mut shared_chunks = 0;
        let mut total_chunks = 0;
        for (s, t) in pairs {
            shared_chunks += s;
            total_chunks += t;
        }
        ChunkSharing {
            shared_chunks,
            total_chunks,
        }
    }
}

/// Immutable, `Send + Sync`, chunked copy-on-write snapshot of one [`Circuit`] revision
/// (context-plan.md section 11.3, `C5.1`).
///
/// Cloning is O(1) (`Arc::clone`) with zero allocations. Every column is held in `4,096`-row
/// chunks behind `Arc`, so consecutive snapshots share unmodified chunks by pointer.
#[derive(Debug, Clone)]
pub struct CircuitSnapshot {
    inner: Arc<SnapshotInner>,
}

// Compile-time proof that `CircuitSnapshot` can be shared freely across reader threads.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync + 'static>() {}
    assert_send_sync::<CircuitSnapshot>();
    assert_send_sync::<SnapshotStore>();
    assert_send_sync::<SnapshotReader>();
};

impl CircuitSnapshot {
    /// Publishes a standalone snapshot directly from `circuit`.
    pub fn from_circuit(circuit: &Circuit) -> Self {
        let (snap, _) = publish_inner(None, circuit);
        snap
    }

    /// Returns `true` if `self` and `other` point to the exact same published snapshot instance.
    #[inline]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// Counts how many `4,096`-row chunks in `self` share an `Arc` pointer with `other`.
    pub fn chunk_sharing_with(&self, other: &Self) -> ChunkSharing {
        self.inner.chunk_sharing_with(&other.inner)
    }

    /// Document lineage this snapshot was published from (`CD18`, `CINV5`).
    #[inline]
    pub fn lineage(&self) -> DocLineage {
        self.inner.lineage
    }

    /// Document revision this snapshot represents (section 11.3).
    #[inline]
    pub fn revision(&self) -> u64 {
        self.inner.revision
    }

    #[inline]
    pub(crate) fn build_id(&self) -> u64 {
        self.inner.build_id
    }

    /// Verifies that this snapshot's `(lineage, revision)` matches `doc` (`CD18`, `CINV5`).
    #[inline]
    pub fn check_fresh(&self, doc: &Doc) -> Result<(), Stale> {
        let doc_lineage = doc.lineage();
        let doc_revision = doc.revision();
        if self.inner.lineage != doc_lineage || self.inner.revision != doc_revision {
            return Err(Stale {
                circuit_lineage: self.inner.lineage,
                circuit_revision: self.inner.revision,
                doc_lineage,
                doc_revision,
            });
        }
        Ok(())
    }

    /// Number of live parts in the snapshot.
    #[inline]
    pub fn part_count(&self) -> usize {
        self.inner.part_rows_ordered.len()
    }

    /// Number of live pins in the snapshot.
    #[inline]
    pub fn pin_count(&self) -> usize {
        self.inner.live_pin_count
    }

    /// Number of live logical nets in the snapshot.
    #[inline]
    pub fn net_count(&self) -> usize {
        self.inner.net_rows_ordered.len()
    }

    /// Read-only access to the snapshot's string interner.
    #[inline]
    pub fn interner(&self) -> &Interner {
        &self.inner.interner
    }

    /// Resolves an interned string handle against the snapshot's interner.
    #[inline]
    pub fn str_of(&self, id: StrId) -> &str {
        self.inner.interner.resolve(id)
    }

    // ---- Part accessors ----

    /// Looks up the dense [`PartRow`] for a live `PartId`.
    #[inline]
    pub fn part_row(&self, id: PartId) -> Option<PartRow> {
        let raw = *self.inner.part_id_to_row.get(id.0 as usize)?;
        (raw != ROW_NONE).then_some(PartRow(raw))
    }

    /// Iterates all part rows in ascending `PartId` order.
    #[inline]
    pub fn part_rows(&self) -> impl ExactSizeIterator<Item = PartRow> + DoubleEndedIterator + '_ {
        self.inner.part_rows_ordered.all().iter().copied()
    }

    #[inline]
    pub fn part_id(&self, row: PartRow) -> PartId {
        *self.inner.part_ids.get(row.index()).expect("valid PartRow")
    }

    #[inline]
    pub fn part_designator_id(&self, row: PartRow) -> StrId {
        *self
            .inner
            .part_designators
            .get(row.index())
            .expect("valid PartRow")
    }

    #[inline]
    pub fn part_designator(&self, row: PartRow) -> &str {
        self.str_of(self.part_designator_id(row))
    }

    #[inline]
    pub fn part_value_id(&self, row: PartRow) -> StrId {
        *self
            .inner
            .part_values
            .get(row.index())
            .expect("valid PartRow")
    }

    #[inline]
    pub fn part_value(&self, row: PartRow) -> &str {
        self.str_of(self.part_value_id(row))
    }

    #[inline]
    pub fn part_symbol(&self, row: PartRow) -> SymbolId {
        *self
            .inner
            .part_symbols
            .get(row.index())
            .expect("valid PartRow")
    }

    #[inline]
    pub fn part_symbol_class(&self, row: PartRow) -> SymbolClass {
        *self
            .inner
            .part_symbol_classes
            .get(row.index())
            .expect("valid PartRow")
    }

    #[inline]
    pub fn part_body(&self, row: PartRow) -> Rect {
        *self
            .inner
            .part_bodies
            .get(row.index())
            .expect("valid PartRow")
    }

    /// Iterates the [`PinRow`]s of `row` in stored pin index order (`0..len`).
    #[inline]
    pub fn part_pin_rows(
        &self,
        row: PartRow,
    ) -> impl ExactSizeIterator<Item = PinRow> + DoubleEndedIterator {
        let r = *self
            .inner
            .part_pin_ranges
            .get(row.index())
            .expect("valid PartRow");
        (r.start..(r.start + r.len)).map(PinRow)
    }

    // ---- Pin accessors ----

    /// Looks up the dense [`PinRow`] for `(part, pin_index)`.
    #[inline]
    pub fn pin_row(&self, part: PartId, pin_index: u32) -> Option<PinRow> {
        let part_row = self.part_row(part)?;
        let range = *self.inner.part_pin_ranges.get(part_row.index())?;
        (pin_index < range.len).then(|| PinRow(range.start + pin_index))
    }

    #[inline]
    pub fn pin_part_row(&self, row: PinRow) -> PartRow {
        *self
            .inner
            .pin_part_rows
            .get(row.index())
            .expect("valid PinRow")
    }

    #[inline]
    pub fn pin_part_id(&self, row: PinRow) -> PartId {
        self.part_id(self.pin_part_row(row))
    }

    #[inline]
    pub fn pin_index(&self, row: PinRow) -> u32 {
        *self
            .inner
            .pin_indices
            .get(row.index())
            .expect("valid PinRow")
    }

    #[inline]
    pub fn pin_number_id(&self, row: PinRow) -> Option<StrId> {
        *self
            .inner
            .pin_numbers
            .get(row.index())
            .expect("valid PinRow")
    }

    #[inline]
    pub fn pin_number(&self, row: PinRow) -> Option<&str> {
        self.pin_number_id(row).map(|id| self.str_of(id))
    }

    #[inline]
    pub fn pin_name(&self, row: PinRow) -> Option<&str> {
        (*self.inner.pin_names.get(row.index()).expect("valid PinRow")).map(|id| self.str_of(id))
    }

    #[inline]
    pub fn pin_role(&self, row: PinRow) -> PinRole {
        *self.inner.pin_roles.get(row.index()).expect("valid PinRow")
    }

    #[inline]
    pub fn pin_net_row(&self, row: PinRow) -> NetRow {
        *self.inner.pin_nets.get(row.index()).expect("valid PinRow")
    }

    #[inline]
    pub fn pin_position(&self, row: PinRow) -> Pt {
        *self
            .inner
            .pin_positions
            .get(row.index())
            .expect("valid PinRow")
    }

    /// O(1) point query: returns the [`NetRef`] of `(part, pin_index)`, echoing this snapshot's
    /// revision (CB3, section 11.3).
    #[inline]
    pub fn net_of_pin(&self, part: PartId, pin_index: u32) -> Option<NetRef> {
        let pin_row = self.pin_row(part, pin_index)?;
        Some(NetRef {
            row: self.pin_net_row(pin_row),
            revision: self.inner.revision,
        })
    }

    // ---- Net accessors ----

    /// Iterates all live net rows in CD18 net order (pin nets, then label-only nets, then
    /// wire-only islands).
    #[inline]
    pub fn net_rows(&self) -> impl ExactSizeIterator<Item = NetRow> + DoubleEndedIterator + '_ {
        self.inner.net_rows_ordered.all().iter().copied()
    }

    /// O(1) lookup of a net row by its document `NetId` at this snapshot's revision.
    #[inline]
    pub fn net_row_by_doc_id(&self, id: NetId) -> Option<NetRow> {
        self.inner.net_id_to_row.get(id)
    }

    /// O(1) lookup of a net by its [`CircuitKey`], echoing this snapshot's revision (CB3, 11.3).
    #[inline]
    pub fn net_by_key(&self, key: &CircuitKey) -> Option<NetRef> {
        self.inner
            .key_to_net
            .find(IndexTable::hash_of(key), |r| {
                self.inner.net_keys.get(r as usize) == Some(key)
            })
            .map(|r| NetRef {
                row: NetRow(r),
                revision: self.inner.revision,
            })
    }

    /// O(1) reverse lookup from a display name or candidate label name to matching [`NetRow`]s,
    /// sorted in CD18 net order (CB3, CK13).
    #[inline]
    pub fn nets_by_name(&self, name: &str) -> &[NetRow] {
        let Some(id) = self.inner.interner.get(name) else {
            return &[];
        };
        self.inner.name_to_nets.get(id)
    }

    /// O(1) lookup of the [`NetRow`] containing a live `LabelId`.
    #[inline]
    pub fn label_net_row(&self, id: LabelId) -> Option<NetRow> {
        let raw = *self.inner.label_id_to_net.get(id.0 as usize)?;
        (raw != ROW_NONE).then_some(NetRow(raw))
    }

    #[inline]
    pub fn net_doc_id(&self, row: NetRow) -> NetId {
        *self.inner.net_ids.get(row.index()).expect("valid NetRow")
    }

    #[inline]
    pub fn net_key(&self, row: NetRow) -> &CircuitKey {
        self.inner.net_keys.get(row.index()).expect("valid NetRow")
    }

    #[inline]
    pub fn net_display_name_id(&self, row: NetRow) -> StrId {
        *self
            .inner
            .net_display_names
            .get(row.index())
            .expect("valid NetRow")
    }

    #[inline]
    pub fn net_display_name(&self, row: NetRow) -> &str {
        self.str_of(self.net_display_name_id(row))
    }

    /// Other distinct label texts on `row`, sorted in ascending byte order (CK2, CD4).
    #[inline]
    pub fn net_candidate_name_ids(&self, row: NetRow) -> ChunkedSlice<'_, StrId> {
        let r = *self
            .inner
            .net_candidate_ranges
            .get(row.index())
            .expect("valid NetRow");
        self.inner
            .csr_candidates
            .slice(r.start as usize, r.len as usize)
    }

    /// Iterates the other distinct label texts on `row` in ascending byte order (CK2, CD4).
    #[inline]
    pub fn net_candidate_names(
        &self,
        row: NetRow,
    ) -> impl ExactSizeIterator<Item = &str> + DoubleEndedIterator + '_ {
        self.net_candidate_name_ids(row)
            .iter()
            .map(|&id| self.str_of(id))
    }

    #[inline]
    pub fn net_kind(&self, row: NetRow) -> NetKind {
        *self.inner.net_kinds.get(row.index()).expect("valid NetRow")
    }

    #[inline]
    pub fn net_kind_evidence(&self, row: NetRow) -> EvidenceTier {
        *self
            .inner
            .net_kind_evidence
            .get(row.index())
            .expect("valid NetRow")
    }

    #[inline]
    pub fn net_flags(&self, row: NetRow) -> NetFlags {
        *self.inner.net_flags.get(row.index()).expect("valid NetRow")
    }

    #[inline]
    pub fn net_is_ground_reference(&self, row: NetRow) -> bool {
        self.net_flags(row).is_ground_reference()
    }

    #[inline]
    pub fn net_is_hub(&self, row: NetRow) -> bool {
        self.net_flags(row).is_hub()
    }

    #[inline]
    pub fn net_changed_at(&self, row: NetRow) -> u64 {
        *self
            .inner
            .net_changed_at
            .get(row.index())
            .expect("valid NetRow")
    }

    /// Member [`PinRow`]s on `row` in CD18 pin order.
    #[inline]
    pub fn net_pin_rows(&self, row: NetRow) -> ChunkedSlice<'_, PinRow> {
        let r = *self
            .inner
            .net_pin_ranges
            .get(row.index())
            .expect("valid NetRow");
        self.inner
            .csr_pin_rows
            .slice(r.start as usize, r.len as usize)
    }

    /// Member `(PartId, stored_pin_index)` pairs on `row` in CD18 pin order.
    #[inline]
    pub fn net_pins(&self, row: NetRow) -> ChunkedSlice<'_, (PartId, u32)> {
        let r = *self
            .inner
            .net_pin_ranges
            .get(row.index())
            .expect("valid NetRow");
        self.inner
            .csr_pin_refs
            .slice(r.start as usize, r.len as usize)
    }

    /// Member [`LabelId`]s on `row` in CD18 label order.
    #[inline]
    pub fn net_labels(&self, row: NetRow) -> ChunkedSlice<'_, LabelId> {
        let r = *self
            .inner
            .net_label_ranges
            .get(row.index())
            .expect("valid NetRow");
        self.inner
            .csr_labels
            .slice(r.start as usize, r.len as usize)
    }

    /// Declared [`GroundEvidence`] items on `row` (CK4).
    #[inline]
    pub fn net_ground_evidence(&self, row: NetRow) -> ChunkedSlice<'_, GroundEvidence> {
        let r = *self
            .inner
            .net_ground_ranges
            .get(row.index())
            .expect("valid NetRow");
        self.inner
            .csr_ground
            .slice(r.start as usize, r.len as usize)
    }

    // ---- Findings accessors ----

    /// Active Tier 0 findings in canonical `(severity, id, handles)` order.
    #[inline]
    pub fn tier0_findings(&self) -> ChunkedSlice<'_, FindingItem> {
        self.inner.tier0_findings.all()
    }

    /// Active Tier 1 findings in canonical `(severity, id, handles)` order.
    #[inline]
    pub fn tier1_findings(&self) -> ChunkedSlice<'_, FindingItem> {
        self.inner.tier1_findings.all()
    }

    /// Active findings across Tier 0 and Tier 1 in canonical `(severity, id, handles)` order.
    #[inline]
    pub fn all_findings(&self) -> ChunkedSlice<'_, FindingItem> {
        self.inner.all_findings.all()
    }

    /// Finding counts broken down by tier at this snapshot's revision.
    #[inline]
    pub fn finding_tier_counts(&self) -> FindingTierCounts {
        self.inner.finding_tier_counts
    }
}

fn publish_inner(
    prev: Option<&CircuitSnapshot>,
    circuit: &Circuit,
) -> (CircuitSnapshot, PublishStats) {
    let prev_inner = prev.map(|s| s.inner.as_ref());

    let mut total_chunks = 0usize;
    let mut reused_chunks = 0usize;
    let mut replaced_chunks = 0usize;

    macro_rules! publish_col {
        ($field:ident, $src:expr) => {{
            let (col, stats) = ChunkedColumn::publish(prev_inner.map(|p| &p.$field), $src);
            total_chunks += stats.total_chunks;
            reused_chunks += stats.reused_chunks;
            replaced_chunks += stats.replaced_chunks;
            (col, stats)
        }};
    }

    let (part_id_to_row, _) = publish_col!(part_id_to_row, &circuit.part_id_to_row);
    let (part_rows_ordered, _) = publish_col!(part_rows_ordered, &circuit.part_rows_ordered);
    let (part_ids, _) = publish_col!(part_ids, &circuit.part_ids);
    let (part_designators, _) = publish_col!(part_designators, &circuit.part_designators);
    let (part_values, _) = publish_col!(part_values, &circuit.part_values);
    let (part_symbols, _) = publish_col!(part_symbols, &circuit.part_symbols);
    let (part_symbol_classes, _) = publish_col!(part_symbol_classes, &circuit.part_symbol_classes);
    let (part_pin_ranges, _) = publish_col!(part_pin_ranges, &circuit.part_pin_ranges);
    let (part_bodies, _) = publish_col!(part_bodies, &circuit.part_bodies);

    let (pin_part_rows, _) = publish_col!(pin_part_rows, &circuit.pin_part_rows);
    let (pin_indices, _) = publish_col!(pin_indices, &circuit.pin_indices);
    let (pin_numbers, _) = publish_col!(pin_numbers, &circuit.pin_numbers);
    let (pin_names, _) = publish_col!(pin_names, &circuit.pin_names);
    let (pin_roles, _) = publish_col!(pin_roles, &circuit.pin_roles);
    let (pin_nets, _) = publish_col!(pin_nets, &circuit.pin_nets);
    let (pin_positions, _) = publish_col!(pin_positions, &circuit.pin_positions);

    let (label_id_to_net, _) = publish_col!(label_id_to_net, &circuit.label_id_to_net);

    let (net_rows_ordered, net_rows_ordered_stats) =
        publish_col!(net_rows_ordered, &circuit.net_rows_ordered);
    let (net_live, net_live_stats) = publish_col!(net_live, &circuit.net_live);
    let (net_ids, net_ids_stats) = publish_col!(net_ids, &circuit.net_ids);
    let (net_keys, net_keys_stats) = publish_col!(net_keys, &circuit.net_keys);
    let (net_display_names, net_display_names_stats) =
        publish_col!(net_display_names, &circuit.net_display_names);
    let (net_kinds, _) = publish_col!(net_kinds, &circuit.net_kinds);
    let (net_kind_evidence, _) = publish_col!(net_kind_evidence, &circuit.net_kind_evidence);
    let (net_flags, _) = publish_col!(net_flags, &circuit.net_flags);
    let (net_changed_at, _) = publish_col!(net_changed_at, &circuit.net_changed_at);

    let (net_pin_ranges, _) = publish_col!(net_pin_ranges, &circuit.net_pin_ranges);
    let (csr_pin_rows, _) = publish_col!(csr_pin_rows, &circuit.csr_pin_rows);
    let (csr_pin_refs, _) = publish_col!(csr_pin_refs, &circuit.csr_pin_refs);

    let (net_label_ranges, _) = publish_col!(net_label_ranges, &circuit.net_label_ranges);
    let (csr_labels, _) = publish_col!(csr_labels, &circuit.csr_labels);

    let (net_candidate_ranges, net_candidate_ranges_stats) =
        publish_col!(net_candidate_ranges, &circuit.net_candidate_ranges);
    let (csr_candidates, csr_candidates_stats) =
        publish_col!(csr_candidates, &circuit.csr_candidates);

    let (net_ground_ranges, _) = publish_col!(net_ground_ranges, &circuit.net_ground_ranges);
    let (csr_ground, _) = publish_col!(csr_ground, &circuit.csr_ground);

    let (tier0_findings, _) = publish_col!(tier0_findings, circuit.tier0_findings());
    let (tier1_findings, _) = publish_col!(tier1_findings, circuit.tier1_findings());
    let (all_findings, _) = publish_col!(all_findings, circuit.all_findings());

    // `Interner` is strictly append-only across forward incremental `Circuit::update` transitions
    // on a single `Circuit` (same `(lineage, build_id)`). Rebuilds assign a fresh `build_id`.
    // Callers using `SnapshotPublisher` directly must pair one publisher with one `Circuit` (and
    // call `reset()` before switching to a diverged `Circuit::clone`, even at a higher revision);
    // `SnapshotStore` enforces this by construction because it owns the live `Circuit` and bumps
    // `replace_epoch` on `replace()`.
    let can_reuse_interner = prev_inner.is_some_and(|p| {
        p.lineage == circuit.source_lineage
            && p.build_id == circuit.build_id
            && p.revision < circuit.revision
            && p.interner.len() == circuit.interner.len()
    });
    let (interner, reused_interner) = if can_reuse_interner {
        (
            Arc::clone(&prev_inner.expect("checked above").interner),
            true,
        )
    } else {
        (Arc::new(circuit.interner.clone()), false)
    };

    let net_id_to_row = if let Some(p) = prev_inner
        && p.lineage == circuit.source_lineage
        && p.build_id == circuit.build_id
        && p.revision < circuit.revision
        && net_ids_stats.unchanged
        && net_live_stats.unchanged
        && net_rows_ordered_stats.unchanged
    {
        Arc::clone(&p.net_id_to_row)
    } else {
        Arc::new(circuit.net_id_to_row.clone())
    };

    let key_to_net = if let Some(p) = prev_inner
        && p.lineage == circuit.source_lineage
        && p.build_id == circuit.build_id
        && p.revision < circuit.revision
        && net_keys_stats.unchanged
        && net_live_stats.unchanged
        && net_rows_ordered_stats.unchanged
    {
        Arc::clone(&p.key_to_net)
    } else {
        let mut table = IndexTable::with_capacity(circuit.net_rows_ordered.len());
        for &row in &circuit.net_rows_ordered {
            table.insert_new(IndexTable::hash_of(&circuit.net_keys[row.index()]), row.0);
        }
        Arc::new(table)
    };

    let name_to_nets = if let Some(p) = prev_inner
        && reused_interner
        && net_display_names_stats.unchanged
        && net_candidate_ranges_stats.unchanged
        && csr_candidates_stats.unchanged
        && net_live_stats.unchanged
        && net_rows_ordered_stats.unchanged
    {
        Arc::clone(&p.name_to_nets)
    } else {
        Arc::new(circuit.name_to_nets.clone())
    };

    let snap = CircuitSnapshot {
        inner: Arc::new(SnapshotInner {
            lineage: circuit.source_lineage,
            revision: circuit.revision,
            build_id: circuit.build_id,
            interner,
            part_id_to_row,
            part_rows_ordered,
            part_ids,
            part_designators,
            part_values,
            part_symbols,
            part_symbol_classes,
            part_pin_ranges,
            part_bodies,
            live_pin_count: circuit.live_pin_count,
            pin_part_rows,
            pin_indices,
            pin_numbers,
            pin_names,
            pin_roles,
            pin_nets,
            pin_positions,
            label_id_to_net,
            net_rows_ordered,
            net_live,
            net_ids,
            net_keys,
            net_display_names,
            net_kinds,
            net_kind_evidence,
            net_flags,
            net_changed_at,
            net_pin_ranges,
            csr_pin_rows,
            csr_pin_refs,
            net_label_ranges,
            csr_labels,
            net_candidate_ranges,
            csr_candidates,
            net_ground_ranges,
            csr_ground,
            tier0_findings,
            tier1_findings,
            all_findings,
            finding_tier_counts: circuit.finding_tier_counts(),
            net_id_to_row,
            key_to_net,
            name_to_nets,
        }),
    };

    let stats = PublishStats {
        published: true,
        total_chunks,
        reused_chunks,
        replaced_chunks,
        reused_interner,
    };
    (snap, stats)
}

/// Single-writer lazy publisher that turns a [`Circuit`] into chunked copy-on-write
/// [`CircuitSnapshot`]s on first read after a revision change (section 11.3, `C5.1`).
///
/// Pair one [`SnapshotPublisher`] with one live [`Circuit`] following `Circuit::update`
/// transitions of a single document (never `Circuit::update_preview` forks or alternating
/// diverged `Circuit::clone`s). Call [`SnapshotPublisher::reset`] before reusing a publisher with
/// a different or diverged `Circuit` instance — even if its revision is higher — so interner and
/// index caches are never shared across diverged clones.
#[derive(Debug, Default)]
pub struct SnapshotPublisher {
    latest: Option<CircuitSnapshot>,
    last_stats: PublishStats,
}

impl SnapshotPublisher {
    /// Creates an empty publisher with no snapshot published yet.
    #[inline]
    pub const fn new() -> Self {
        Self {
            latest: None,
            last_stats: PublishStats {
                published: false,
                total_chunks: 0,
                reused_chunks: 0,
                replaced_chunks: 0,
                reused_interner: false,
            },
        }
    }

    /// Returns the snapshot for `circuit`'s current state, publishing lazily only when the
    /// circuit's `(lineage, revision, build_id)` moved since the last publication.
    ///
    /// Repeated calls at the same revision allocate nothing and return a clone of the existing
    /// `Arc`-backed [`CircuitSnapshot`].
    pub fn publish(&mut self, circuit: &Circuit) -> CircuitSnapshot {
        if let Some(existing) = self.latest.as_ref()
            && existing.lineage() == circuit.source_lineage
            && existing.revision() == circuit.revision
            && existing.build_id() == circuit.build_id
        {
            let total = existing.inner.total_chunks();
            self.last_stats = PublishStats {
                published: false,
                total_chunks: total,
                reused_chunks: total,
                replaced_chunks: 0,
                reused_interner: true,
            };
            return existing.clone();
        }

        let (snap, stats) = publish_inner(self.latest.as_ref(), circuit);
        self.last_stats = stats;
        self.latest = Some(snap.clone());
        snap
    }

    /// Returns the most recently published snapshot without publishing a new one.
    #[inline]
    pub fn latest(&self) -> Option<CircuitSnapshot> {
        self.latest.clone()
    }

    /// Returns `true` if no snapshot has been published yet or if `circuit` has moved past the
    /// last published snapshot.
    #[inline]
    pub fn is_stale(&self, circuit: &Circuit) -> bool {
        self.latest.as_ref().is_none_or(|snap| {
            snap.lineage() != circuit.source_lineage
                || snap.revision() != circuit.revision
                || snap.build_id() != circuit.build_id
        })
    }

    /// Statistics from the most recent [`Self::publish`] call.
    #[inline]
    pub const fn last_stats(&self) -> PublishStats {
        self.last_stats
    }

    /// Clears the cached snapshot so the next [`Self::publish`] publishes cleanly from scratch.
    #[inline]
    pub fn reset(&mut self) {
        self.latest = None;
        self.last_stats = PublishStats::default();
    }
}

struct PublishedState {
    replace_epoch: u64,
    publisher: SnapshotPublisher,
}

struct StoreState {
    /// Strict lock hierarchy (acyclic by construction):
    /// - Writer acquires only `live.write()`.
    /// - `latest()` acquires only the leaf lock `latest.read()` (never blocks on `live` or
    ///   `publisher`).
    /// - `last_stats()` acquires only the leaf lock `last_stats.lock()`.
    /// - `snapshot()` fast path checks `published_gen`, then acquires `latest.read()` and
    ///   `last_stats.lock()` separately without touching `live` or `publisher`.
    /// - `snapshot()` slow path acquires `publisher`, then `live.read()` (released before taking
    ///   leaf locks), then `latest.write()` and `last_stats.lock()`.
    live: RwLock<Circuit>,
    publisher: Mutex<PublishedState>,
    latest: RwLock<Option<CircuitSnapshot>>,
    last_stats: Mutex<PublishStats>,
    /// Monotonic generation bumped by the writer whenever `live` changes. Starts at 1 while
    /// `published_gen` starts at 0 so the first read triggers lazy publication.
    live_gen: AtomicU64,
    /// Generation of the snapshot stored in `latest`, updated with `Release` after `latest` is
    /// written so any reader seeing `published_gen >= target_gen` sees that snapshot in `latest`.
    published_gen: AtomicU64,
    /// Bumped on [`SnapshotStore::replace`] so a replaced circuit never reuses chunks or an
    /// interner from a diverged clone that happened to share `(lineage, build_id)`.
    replace_epoch: AtomicU64,
}

/// Thread-safe owner of a live [`Circuit`] that serves lazy, chunked copy-on-write
/// [`CircuitSnapshot`]s to readers on any thread (context-plan.md section 11.3, `C5.1`, `CINV6`).
///
/// [`SnapshotStore::update`] mutates the live [`Circuit`] in place and performs **zero** snapshot
/// publication and **zero** heap allocations once warm (`CINV6`). Any [`SnapshotReader`] on
/// another thread publishes lazily on the first read after a revision move and always observes
/// one consistent revision.
pub struct SnapshotStore {
    state: Arc<StoreState>,
}

/// Cloneable, `Send + Sync` reader handle for acquiring consistent [`CircuitSnapshot`]s from
/// another thread (section 11.3, `C5.1`).
#[derive(Clone)]
pub struct SnapshotReader {
    state: Arc<StoreState>,
}

impl SnapshotStore {
    /// Wraps an already-built [`Circuit`]. No snapshot is published until the first reader call.
    pub fn new(circuit: Circuit) -> Self {
        Self {
            state: Arc::new(StoreState {
                live: RwLock::new(circuit),
                publisher: Mutex::new(PublishedState {
                    replace_epoch: 0,
                    publisher: SnapshotPublisher::new(),
                }),
                latest: RwLock::new(None),
                last_stats: Mutex::new(PublishStats::default()),
                live_gen: AtomicU64::new(1),
                published_gen: AtomicU64::new(0),
                replace_epoch: AtomicU64::new(0),
            }),
        }
    }

    /// Builds a [`Circuit`] from `(doc, symbols)` and wraps it in a [`SnapshotStore`].
    pub fn build(doc: &Doc, symbols: &SymbolLibrary) -> Self {
        Self::new(Circuit::build(doc, symbols))
    }

    /// Creates a `Send + Sync` [`SnapshotReader`] handle for another thread.
    #[inline]
    pub fn reader(&self) -> SnapshotReader {
        SnapshotReader {
            state: Arc::clone(&self.state),
        }
    }

    /// Updates the live [`Circuit`] from `change` without publishing any snapshot (`CINV6`).
    ///
    /// Publishing happens lazily on the next [`SnapshotReader::snapshot`] or
    /// [`SnapshotStore::snapshot`] call. Validated no-op updates leave the generation unchanged so
    /// already-published snapshots remain hot on the fast path.
    ///
    /// # Panics
    ///
    /// Panics if the internal circuit lock was poisoned by an earlier writer panic.
    pub fn update(&self, doc: &Doc, symbols: &SymbolLibrary, change: &Change) {
        let mut circuit = self
            .state
            .live
            .write()
            .expect("snapshot store circuit lock poisoned");
        let before = (circuit.source_lineage, circuit.revision, circuit.build_id);
        circuit.update(doc, symbols, change);
        let after = (circuit.source_lineage, circuit.revision, circuit.build_id);
        if before != after {
            self.state.live_gen.fetch_add(1, Ordering::Release);
        }
    }

    /// Replaces the live [`Circuit`] wholesale without publishing until the next read.
    ///
    /// # Panics
    ///
    /// Panics if the internal circuit lock was poisoned by an earlier writer panic.
    pub fn replace(&self, circuit: Circuit) {
        let mut guard = self
            .state
            .live
            .write()
            .expect("snapshot store circuit lock poisoned");
        *guard = circuit;
        self.state.replace_epoch.fetch_add(1, Ordering::Release);
        self.state.live_gen.fetch_add(1, Ordering::Release);
    }

    /// Borrows the live [`Circuit`] read-only in unit tests without publishing.
    ///
    /// Kept test-only so callers cannot re-enter `SnapshotStore` (e.g. calling `replace` or
    /// `snapshot`) while holding `live.read()`.
    #[cfg(test)]
    fn with_circuit<R>(&self, f: impl FnOnce(&Circuit) -> R) -> R {
        let guard = self
            .state
            .live
            .read()
            .expect("snapshot store circuit lock poisoned");
        f(&guard)
    }

    /// Acquires a consistent [`CircuitSnapshot`], publishing lazily if the revision moved.
    #[inline]
    pub fn snapshot(&self) -> CircuitSnapshot {
        self.reader().snapshot()
    }

    /// Returns the last already-published snapshot without blocking on the writer or triggering
    /// publication.
    #[inline]
    pub fn latest(&self) -> Option<CircuitSnapshot> {
        self.reader().latest()
    }

    /// Statistics from the most recent publication attempt.
    pub fn last_stats(&self) -> PublishStats {
        self.reader().last_stats()
    }
}

impl SnapshotReader {
    /// Returns a consistent [`CircuitSnapshot`] for the current circuit revision.
    ///
    /// - If the circuit has not moved since the last publication, returns a cached `Arc` clone
    ///   without touching the live `Circuit` lock or the publisher mutex, and with zero
    ///   allocations.
    /// - On the first read after a revision change, acquires a read lock on the live `Circuit`,
    ///   publishes only dirty `4,096`-row chunks, updates the cached snapshot, and returns it.
    ///
    /// # Panics
    ///
    /// Panics if a slow-path publication encounters a poisoned circuit lock (never publishes a
    /// potentially torn `Circuit` after a writer panic) or a poisoned internal lock. A cached
    /// fast-path read returns the previously published intact snapshot without acquiring the
    /// live lock.
    pub fn snapshot(&self) -> CircuitSnapshot {
        let target_gen = self.state.live_gen.load(Ordering::Acquire);

        // Lock-light fast path: never touches `publisher` or `live`.
        if self.state.published_gen.load(Ordering::Acquire) >= target_gen
            && let Some(snap) = self
                .state
                .latest
                .read()
                .expect("snapshot latest lock poisoned")
                .clone()
        {
            let total = snap.inner.total_chunks();
            *self
                .state
                .last_stats
                .lock()
                .expect("snapshot stats lock poisoned") = PublishStats {
                published: false,
                total_chunks: total,
                reused_chunks: total,
                replaced_chunks: 0,
                reused_interner: true,
            };
            return snap;
        }

        let mut pub_state = self
            .state
            .publisher
            .lock()
            .expect("snapshot publisher lock poisoned");

        // Re-check after winning the publisher mutex: another reader may have published while we
        // waited.
        if self.state.published_gen.load(Ordering::Acquire) >= target_gen
            && let Some(snap) = self
                .state
                .latest
                .read()
                .expect("snapshot latest lock poisoned")
                .clone()
        {
            let total = snap.inner.total_chunks();
            *self
                .state
                .last_stats
                .lock()
                .expect("snapshot stats lock poisoned") = PublishStats {
                published: false,
                total_chunks: total,
                reused_chunks: total,
                replaced_chunks: 0,
                reused_interner: true,
            };
            return snap;
        }

        // Hold `live.read()` while reading `cur_gen` and `cur_epoch` so the published generation
        // matches the exact consistent `Circuit` state under the read lock.
        let circuit = self
            .state
            .live
            .read()
            .expect("snapshot store circuit lock poisoned");
        let cur_gen = self.state.live_gen.load(Ordering::Acquire);
        let cur_epoch = self.state.replace_epoch.load(Ordering::Acquire);

        if pub_state.replace_epoch != cur_epoch {
            pub_state.publisher.reset();
            pub_state.replace_epoch = cur_epoch;
        }

        let (snap, stats) = if self.state.published_gen.load(Ordering::Acquire) >= cur_gen
            && let Some(existing) = pub_state.publisher.latest()
        {
            let total = existing.inner.total_chunks();
            (
                existing,
                PublishStats {
                    published: false,
                    total_chunks: total,
                    reused_chunks: total,
                    replaced_chunks: 0,
                    reused_interner: true,
                },
            )
        } else {
            let published = pub_state.publisher.publish(&circuit);
            let stats = pub_state.publisher.last_stats();
            (published, stats)
        };
        drop(circuit);

        // Publish into the leaf `latest` slot BEFORE releasing `published_gen` so any reader
        // observing `published_gen >= cur_gen` is guaranteed to find this snapshot in `latest`.
        *self
            .state
            .latest
            .write()
            .expect("snapshot latest lock poisoned") = Some(snap.clone());
        *self
            .state
            .last_stats
            .lock()
            .expect("snapshot stats lock poisoned") = stats;
        self.state.published_gen.store(cur_gen, Ordering::Release);
        snap
    }

    /// Returns the most recently published snapshot without triggering publication and without
    /// waiting on `live` or the slow-path publisher mutex.
    pub fn latest(&self) -> Option<CircuitSnapshot> {
        self.state
            .latest
            .read()
            .expect("snapshot latest lock poisoned")
            .clone()
    }

    /// Statistics from the most recent publication attempt.
    pub fn last_stats(&self) -> PublishStats {
        *self
            .state
            .last_stats
            .lock()
            .expect("snapshot stats lock poisoned")
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        sync::{
            Arc, Barrier,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
        thread,
    };

    use omnia_doc::{
        Command, Doc, ItemId, Label, LabelId, Orient, Params, Part, PartId, PlaceDef, Pt, Rect,
        TextField, Wire, WireId,
    };
    use omnia_symbols::SymbolLibrary;
    use proptest::prelude::*;

    use super::*;

    const STEP: i32 = 2_540_000;

    fn pt(gx: i32, gy: i32) -> Pt {
        Pt {
            x: gx * STEP,
            y: gy * STEP,
        }
    }

    fn place_part(
        doc: &mut Doc,
        symbols: &SymbolLibrary,
        symbol_name: &str,
        at: Pt,
        desig: &str,
        val: &str,
    ) -> PartId {
        let sym = symbols.by_name(symbol_name).expect("builtin symbol");
        let sym_def = symbols.get(sym);
        let local_pins = sym_def.pins.iter().map(|p| p.at).collect();
        let c = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: sym,
                    at,
                    orient: Orient::IDENTITY,
                    designator: Arc::from(desig),
                    value: Arc::from(val),
                },
                local_pins,
                local_bounds: sym_def.bounds,
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            })
            .expect("place part");
        match c.added[..] {
            [ItemId::Part(id)] => id,
            ref other => panic!("expected PlacedPart, got {other:?}"),
        }
    }

    fn place_resistor(
        doc: &mut Doc,
        symbols: &SymbolLibrary,
        at: Pt,
        desig: &str,
        val: &str,
    ) -> PartId {
        let sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
        let c = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: sym,
                    at,
                    orient: Orient::IDENTITY,
                    designator: Arc::from(desig),
                    value: Arc::from(val),
                },
                local_pins: vec![pt(-2, 0), pt(2, 0)],
                local_bounds: Rect::new(pt(-2, -1), pt(2, 1)).unwrap(),
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            })
            .unwrap();
        match c.added[..] {
            [ItemId::Part(id)] => id,
            ref other => panic!("expected PlacedPart, got {other:?}"),
        }
    }

    fn add_wire(doc: &mut Doc, a: Pt, b: Pt) -> WireId {
        let c = doc.apply(Command::AddWires(vec![Wire { a, b }])).unwrap();
        match c.added[..] {
            [ItemId::Wire(id), ..] => id,
            ref other => panic!("expected AddedWire, got {other:?}"),
        }
    }

    fn add_label(doc: &mut Doc, at: Pt, text: &str) -> LabelId {
        let c = doc
            .apply(Command::AddLabel(Label {
                at,
                text: Arc::from(text),
            }))
            .unwrap();
        match c.added[..] {
            [ItemId::Label(id)] => id,
            ref other => panic!("expected AddedLabel, got {other:?}"),
        }
    }

    /// Asserts that every observable field of `snap` matches `circuit` identically.
    fn assert_snapshot_equals_circuit(snap: &CircuitSnapshot, circuit: &Circuit) {
        assert_eq!(snap.lineage(), circuit.lineage());
        assert_eq!(snap.revision(), circuit.revision());
        assert_eq!(snap.part_count(), circuit.part_count());
        assert_eq!(snap.pin_count(), circuit.pin_count());
        assert_eq!(snap.net_count(), circuit.net_count());

        let snap_parts: Vec<PartRow> = snap.part_rows().collect();
        let circ_parts: Vec<PartRow> = circuit.part_rows().collect();
        assert_eq!(snap_parts, circ_parts);
        for row in snap_parts {
            let pid = circuit.part_id(row);
            assert_eq!(snap.part_id(row), pid);
            assert_eq!(snap.part_row(pid), Some(row));
            assert_eq!(snap.part_designator(row), circuit.part_designator(row));
            assert_eq!(snap.part_value(row), circuit.part_value(row));
            assert_eq!(snap.part_symbol(row), circuit.part_symbol(row));
            assert_eq!(snap.part_symbol_class(row), circuit.part_symbol_class(row));
            assert_eq!(snap.part_body(row), circuit.part_bodies[row.index()]);

            let snap_pins: Vec<PinRow> = snap.part_pin_rows(row).collect();
            let circ_pins: Vec<PinRow> = circuit.part_pin_rows(row).collect();
            assert_eq!(snap_pins, circ_pins);
            for pin in snap_pins {
                assert_eq!(snap.pin_part_row(pin), circuit.pin_part_row(pin));
                assert_eq!(snap.pin_part_id(pin), circuit.pin_part_id(pin));
                assert_eq!(snap.pin_index(pin), circuit.pin_index(pin));
                assert_eq!(snap.pin_number(pin), circuit.pin_number(pin));
                assert_eq!(snap.pin_name(pin), circuit.pin_name(pin));
                assert_eq!(snap.pin_role(pin), circuit.pin_role(pin));
                assert_eq!(snap.pin_net_row(pin), circuit.pin_net_row(pin));
                assert_eq!(snap.pin_position(pin), circuit.pin_position(pin));
                assert_eq!(
                    snap.net_of_pin(pid, circuit.pin_index(pin)),
                    circuit.net_of_pin(pid, circuit.pin_index(pin))
                );
            }
        }

        let snap_nets: Vec<NetRow> = snap.net_rows().collect();
        let circ_nets: Vec<NetRow> = circuit.net_rows().collect();
        assert_eq!(snap_nets, circ_nets);
        for row in snap_nets {
            let doc_id = circuit.net_doc_id(row);
            let key = circuit.net_key(row);
            let name = circuit.net_display_name(row);
            assert_eq!(snap.net_doc_id(row), doc_id);
            assert_eq!(snap.net_row_by_doc_id(doc_id), Some(row));
            assert_eq!(snap.net_key(row), key);
            assert_eq!(snap.net_by_key(key), circuit.net_by_key(key));
            assert_eq!(snap.net_display_name(row), name);
            assert_eq!(snap.nets_by_name(name), circuit.nets_by_name(name));
            let snap_cands: Vec<&str> = snap.net_candidate_names(row).collect();
            let circ_cands: Vec<&str> = circuit.net_candidate_names(row).collect();
            assert_eq!(snap_cands, circ_cands);
            for cand in &snap_cands {
                assert_eq!(snap.nets_by_name(cand), circuit.nets_by_name(cand));
            }
            assert_eq!(snap.net_kind(row), circuit.net_kind(row));
            assert_eq!(snap.net_kind_evidence(row), circuit.net_kind_evidence(row));
            assert_eq!(snap.net_flags(row), circuit.net_flags(row));
            assert_eq!(
                snap.net_is_ground_reference(row),
                circuit.net_is_ground_reference(row)
            );
            assert_eq!(snap.net_is_hub(row), circuit.net_is_hub(row));
            assert_eq!(snap.net_changed_at(row), circuit.net_changed_at(row));
            assert_eq!(snap.net_pin_rows(row), circuit.net_pin_rows(row));
            assert_eq!(snap.net_pins(row), circuit.net_pins(row));
            assert_eq!(snap.net_labels(row), circuit.net_labels(row));
            assert_eq!(
                snap.net_ground_evidence(row),
                circuit.net_ground_evidence(row)
            );
            for &lid in snap.net_labels(row) {
                assert_eq!(snap.label_net_row(lid), Some(row));
            }
        }

        assert_eq!(snap.tier0_findings(), circuit.tier0_findings());
        assert_eq!(snap.tier1_findings(), circuit.tier1_findings());
        assert_eq!(snap.all_findings(), circuit.all_findings());
        assert_eq!(snap.finding_tier_counts(), circuit.finding_tier_counts());
    }

    /// Asserts that `snap` matches a fresh `Circuit::build` semantically across canonical order
    /// (allowing dense-row recycling and CD5 `net_changed_at` backdating on incremental updates).
    fn assert_snapshot_semantically_equals_rebuild(snap: &CircuitSnapshot, rebuilt: &Circuit) {
        assert_eq!(snap.lineage(), rebuilt.lineage());
        assert_eq!(snap.revision(), rebuilt.revision());
        assert_eq!(snap.part_count(), rebuilt.part_count());
        assert_eq!(snap.pin_count(), rebuilt.pin_count());
        assert_eq!(snap.net_count(), rebuilt.net_count());

        for (sr, rr) in snap.part_rows().zip(rebuilt.part_rows()) {
            let pid = rebuilt.part_id(rr);
            assert_eq!(snap.part_id(sr), pid);
            assert_eq!(snap.part_row(pid), Some(sr));
            assert_eq!(snap.part_designator(sr), rebuilt.part_designator(rr));
            assert_eq!(snap.part_value(sr), rebuilt.part_value(rr));
            assert_eq!(snap.part_symbol(sr), rebuilt.part_symbol(rr));
            assert_eq!(snap.part_symbol_class(sr), rebuilt.part_symbol_class(rr));
            assert_eq!(snap.part_body(sr), rebuilt.part_bodies[rr.index()]);

            let s_pins: Vec<PinRow> = snap.part_pin_rows(sr).collect();
            let r_pins: Vec<PinRow> = rebuilt.part_pin_rows(rr).collect();
            assert_eq!(s_pins.len(), r_pins.len());
            for (sp, rp) in s_pins.into_iter().zip(r_pins) {
                assert_eq!(snap.pin_part_id(sp), rebuilt.pin_part_id(rp));
                assert_eq!(snap.pin_index(sp), rebuilt.pin_index(rp));
                assert_eq!(snap.pin_number(sp), rebuilt.pin_number(rp));
                assert_eq!(snap.pin_name(sp), rebuilt.pin_name(rp));
                assert_eq!(snap.pin_role(sp), rebuilt.pin_role(rp));
                assert_eq!(snap.pin_position(sp), rebuilt.pin_position(rp));
                assert_eq!(
                    snap.net_key(snap.pin_net_row(sp)),
                    rebuilt.net_key(rebuilt.pin_net_row(rp))
                );
            }
        }

        for (sn, rn) in snap.net_rows().zip(rebuilt.net_rows()) {
            assert_eq!(snap.net_doc_id(sn), rebuilt.net_doc_id(rn));
            assert_eq!(snap.net_key(sn), rebuilt.net_key(rn));
            let disp = rebuilt.net_display_name(rn);
            assert_eq!(snap.net_display_name(sn), disp);
            let s_by_disp: Vec<&CircuitKey> = snap
                .nets_by_name(disp)
                .iter()
                .map(|&r| snap.net_key(r))
                .collect();
            let r_by_disp: Vec<&CircuitKey> = rebuilt
                .nets_by_name(disp)
                .iter()
                .map(|&r| rebuilt.net_key(r))
                .collect();
            assert_eq!(s_by_disp, r_by_disp);
            let s_cands: Vec<&str> = snap.net_candidate_names(sn).collect();
            let r_cands: Vec<&str> = rebuilt.net_candidate_names(rn).collect();
            assert_eq!(s_cands, r_cands);
            for cand in &s_cands {
                let s_by_cand: Vec<&CircuitKey> = snap
                    .nets_by_name(cand)
                    .iter()
                    .map(|&r| snap.net_key(r))
                    .collect();
                let r_by_cand: Vec<&CircuitKey> = rebuilt
                    .nets_by_name(cand)
                    .iter()
                    .map(|&r| rebuilt.net_key(r))
                    .collect();
                assert_eq!(s_by_cand, r_by_cand);
            }
            assert_eq!(snap.net_kind(sn), rebuilt.net_kind(rn));
            assert_eq!(snap.net_kind_evidence(sn), rebuilt.net_kind_evidence(rn));
            assert_eq!(snap.net_flags(sn), rebuilt.net_flags(rn));
            assert_eq!(
                snap.net_is_ground_reference(sn),
                rebuilt.net_is_ground_reference(rn)
            );
            assert_eq!(snap.net_is_hub(sn), rebuilt.net_is_hub(rn));
            assert!(snap.net_changed_at(sn) <= rebuilt.revision());
            assert_eq!(snap.net_pins(sn), rebuilt.net_pins(rn));
            assert_eq!(snap.net_labels(sn), rebuilt.net_labels(rn));
            assert_eq!(
                snap.net_ground_evidence(sn),
                rebuilt.net_ground_evidence(rn)
            );
        }

        assert_eq!(snap.tier0_findings(), rebuilt.tier0_findings());
        assert_eq!(snap.tier1_findings(), rebuilt.tier1_findings());
        assert_eq!(snap.all_findings(), rebuilt.all_findings());
        assert_eq!(snap.finding_tier_counts(), rebuilt.finding_tier_counts());
    }

    /// Asserts internal cross-column consistency of a single published snapshot (no torn state).
    fn assert_snapshot_self_consistent(snap: &CircuitSnapshot) {
        let rev = snap.revision();
        let mut total_part_pins = 0usize;
        let mut part_seen = 0usize;

        for part_row in snap.part_rows() {
            part_seen += 1;
            let pid = snap.part_id(part_row);
            assert_eq!(snap.part_row(pid), Some(part_row));
            let _ = snap.part_designator(part_row);
            let _ = snap.part_value(part_row);

            for pin_row in snap.part_pin_rows(part_row) {
                total_part_pins += 1;
                assert_eq!(snap.pin_part_row(pin_row), part_row);
                assert_eq!(snap.pin_part_id(pin_row), pid);
                let pin_idx = snap.pin_index(pin_row);
                assert_eq!(snap.pin_row(pid, pin_idx), Some(pin_row));
                let net_row = snap.pin_net_row(pin_row);
                let net_ref = snap.net_of_pin(pid, pin_idx).expect("live pin has NetRef");
                assert_eq!(net_ref.row(), net_row);
                assert_eq!(net_ref.revision(), rev);
                assert!(snap.net_pin_rows(net_row).iter().any(|&p| p == pin_row));
                assert!(
                    snap.net_pins(net_row)
                        .iter()
                        .any(|&(p, i)| p == pid && i == pin_idx)
                );
            }
        }
        assert_eq!(part_seen, snap.part_count());
        assert_eq!(total_part_pins, snap.pin_count());

        let mut total_net_pins = 0usize;
        let mut net_seen = 0usize;
        for net_row in snap.net_rows() {
            net_seen += 1;
            let doc_id = snap.net_doc_id(net_row);
            assert_eq!(snap.net_row_by_doc_id(doc_id), Some(net_row));
            let key = snap.net_key(net_row);
            let by_key = snap.net_by_key(key).expect("live net resolves by key");
            assert_eq!(by_key.row(), net_row);
            assert_eq!(by_key.revision(), rev);
            let name = snap.net_display_name(net_row);
            assert!(snap.nets_by_name(name).contains(&net_row));
            assert!(snap.net_changed_at(net_row) <= rev);

            let pin_rows = snap.net_pin_rows(net_row);
            let pin_refs = snap.net_pins(net_row);
            assert_eq!(pin_rows.len(), pin_refs.len());
            total_net_pins += pin_rows.len();
            for (&pr, &(pid, pidx)) in pin_rows.iter().zip(pin_refs.iter()) {
                assert_eq!(snap.pin_net_row(pr), net_row);
                assert_eq!(snap.pin_part_id(pr), pid);
                assert_eq!(snap.pin_index(pr), pidx);
            }
            for &lid in snap.net_labels(net_row) {
                assert_eq!(snap.label_net_row(lid), Some(net_row));
            }
        }
        assert_eq!(net_seen, snap.net_count());
        assert_eq!(total_net_pins, snap.pin_count());

        let counts = snap.finding_tier_counts();
        assert_eq!(snap.tier0_findings().len(), counts.tier0);
        assert_eq!(snap.tier1_findings().len(), counts.tier1);
        assert_eq!(snap.all_findings().len(), counts.tier0 + counts.tier1);
    }

    #[test]
    fn chunked_column_boundary_straddling_slice_and_cow_sharing() {
        let len = SNAPSHOT_CHUNK_ROWS * 2 + 17;
        let mut data: Vec<u32> = (0..len as u32).collect();
        let (col_a, stats_a) = ChunkedColumn::publish(None, &data);
        assert_eq!(col_a.len(), len);
        assert_eq!(col_a.chunk_count(), 3);
        assert_eq!(stats_a.total_chunks, 3);
        assert_eq!(stats_a.reused_chunks, 0);
        assert_eq!(stats_a.replaced_chunks, 3);

        // Slice strictly inside chunk 0 exposes a contiguous slice.
        let inner = col_a.slice(10, 50);
        assert_eq!(inner.as_contiguous(), Some(&data[10..60]));
        assert_eq!(inner, &data[10..60]);

        // Slice straddling chunk 0 -> chunk 1 boundary (around index 4096).
        let straddle = col_a.slice(SNAPSHOT_CHUNK_ROWS - 5, 12);
        assert!(straddle.as_contiguous().is_none());
        assert_eq!(straddle.len(), 12);
        assert_eq!(straddle.first(), Some(&((SNAPSHOT_CHUNK_ROWS - 5) as u32)));
        assert_eq!(straddle.last(), Some(&((SNAPSHOT_CHUNK_ROWS + 6) as u32)));
        assert_eq!(
            straddle,
            &data[SNAPSHOT_CHUNK_ROWS - 5..SNAPSHOT_CHUNK_ROWS + 7]
        );
        let rev_vals: Vec<u32> = straddle.iter().rev().copied().collect();
        let mut expected_rev = data[SNAPSHOT_CHUNK_ROWS - 5..SNAPSHOT_CHUNK_ROWS + 7].to_vec();
        expected_rev.reverse();
        assert_eq!(rev_vals, expected_rev);
        assert_eq!(
            straddle.to_vec(),
            data[SNAPSHOT_CHUNK_ROWS - 5..SNAPSHOT_CHUNK_ROWS + 7]
        );

        // Mutating one element in chunk 2 shares chunks 0 and 1 by Arc pointer.
        data[SNAPSHOT_CHUNK_ROWS * 2 + 3] = 999_999;
        let (col_b, stats_b) = ChunkedColumn::publish(Some(&col_a), &data);
        assert_eq!(stats_b.total_chunks, 3);
        assert_eq!(stats_b.reused_chunks, 2);
        assert_eq!(stats_b.replaced_chunks, 1);
        assert!(!stats_b.unchanged);
        assert_eq!(col_b.shared_chunks_with(&col_a), (2, 3));
        assert!(Arc::ptr_eq(
            col_a.chunk_arc(0).unwrap(),
            col_b.chunk_arc(0).unwrap()
        ));
        assert!(Arc::ptr_eq(
            col_a.chunk_arc(1).unwrap(),
            col_b.chunk_arc(1).unwrap()
        ));
        assert!(!Arc::ptr_eq(
            col_a.chunk_arc(2).unwrap(),
            col_b.chunk_arc(2).unwrap()
        ));

        // Publishing identical data reuses all 3 chunks and marks unchanged.
        let (col_c, stats_c) = ChunkedColumn::publish(Some(&col_b), &data);
        assert!(stats_c.unchanged);
        assert_eq!(stats_c.reused_chunks, 3);
        assert_eq!(stats_c.replaced_chunks, 0);
        assert!(Arc::ptr_eq(
            col_b.chunks.as_ref().unwrap(),
            col_c.chunks.as_ref().unwrap()
        ));
    }

    #[test]
    fn lazy_publication_and_multi_chunk_sharing_across_4096_boundary() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();

        // Build > 4,096 parts (~10,000 pins, > 4,096 nets) so every major column spans multiple
        // 4,096-row chunks (context-plan.md section 11.3).
        let part_count = SNAPSHOT_CHUNK_ROWS + 200;
        let sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
        let mut cmds = Vec::with_capacity(part_count);
        for i in 0..part_count {
            let x = ((i as i32 % 64) - 32) * 6;
            let y = ((i as i32 / 64) - 34) * 4;
            cmds.push(Command::PlacePart {
                part: Part {
                    symbol: sym,
                    at: pt(x, y),
                    orient: Orient::IDENTITY,
                    designator: Arc::from(format!("R{}", i + 1)),
                    value: Arc::from("10k"),
                },
                local_pins: vec![pt(-2, 0), pt(2, 0)],
                local_bounds: Rect::new(pt(-2, -1), pt(2, 1)).unwrap(),
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            });
        }
        doc.apply(Command::Batch(cmds)).unwrap();
        let r0_id = PartId(0);
        let r1_id = PartId(1);

        let store = SnapshotStore::build(&doc, &symbols);
        let reader = store.reader();

        // Lazy: nothing is published before the first read.
        assert!(reader.latest().is_none());

        let snap1 = reader.snapshot();
        let stats1 = reader.last_stats();
        assert!(stats1.published);
        assert_eq!(stats1.replaced_chunks, stats1.total_chunks);
        assert_eq!(snap1.revision(), doc.revision());
        assert!(snap1.part_count() > SNAPSHOT_CHUNK_ROWS);
        assert!(snap1.pin_count() > SNAPSHOT_CHUNK_ROWS * 2);
        assert!(snap1.net_count() > SNAPSHOT_CHUNK_ROWS * 2);
        assert!(snap1.check_fresh(&doc).is_ok());

        // Second read at the same revision reuses the exact Arc without publishing.
        let snap1_again = reader.snapshot();
        let stats1_again = reader.last_stats();
        assert!(!stats1_again.published);
        assert_eq!(stats1_again.replaced_chunks, 0);
        assert!(snap1.ptr_eq(&snap1_again));

        // Edit one wire joining R1.2 to R2.1: `update` MUST NOT publish!
        let p_a = doc.pins(r0_id).unwrap()[1];
        let p_b = doc.pins(r1_id).unwrap()[0];
        let change = doc
            .apply(Command::AddWires(vec![Wire { a: p_a, b: p_b }]))
            .unwrap();
        store.update(&doc, &symbols, &change);

        // `latest()` still holds snap1 (lazy publication deferred until first read).
        let still_snap1 = reader.latest().expect("previous snapshot still cached");
        assert!(still_snap1.ptr_eq(&snap1));
        assert_eq!(still_snap1.revision(), snap1.revision());
        assert!(still_snap1.check_fresh(&doc).is_err());

        // First read after the edit publishes lazily and shares the majority of chunks by Arc.
        let snap2 = reader.snapshot();
        let stats2 = reader.last_stats();
        assert!(stats2.published);
        assert_eq!(snap2.revision(), doc.revision());
        assert!(snap2.revision() > snap1.revision());
        assert!(stats2.reused_chunks > stats2.replaced_chunks);
        assert!(stats2.replaced_chunks > 0);
        assert!(stats2.reused_interner);

        let sharing = snap2.chunk_sharing_with(&snap1);
        assert_eq!(sharing.shared_chunks, stats2.reused_chunks);
        assert_eq!(sharing.total_chunks, stats2.total_chunks);
        assert!(sharing.shared_chunks > 0);

        // Specifically verify untouched part columns share every chunk by Arc pointer.
        assert_eq!(
            snap2
                .inner
                .part_ids
                .shared_chunks_with(&snap1.inner.part_ids),
            (
                snap2.inner.part_ids.chunk_count(),
                snap2.inner.part_ids.chunk_count()
            )
        );
        assert_eq!(
            snap2
                .inner
                .part_designators
                .shared_chunks_with(&snap1.inner.part_designators),
            (
                snap2.inner.part_designators.chunk_count(),
                snap2.inner.part_designators.chunk_count()
            )
        );
        // Pin net column has 3 chunks (>8,192 pins); chunk 1 and 2 are untouched and pointer-shared.
        assert!(snap2.inner.pin_nets.chunk_count() >= 3);
        assert!(Arc::ptr_eq(
            snap1.inner.pin_nets.chunk_arc(1).unwrap(),
            snap2.inner.pin_nets.chunk_arc(1).unwrap()
        ));
        assert!(Arc::ptr_eq(
            snap1.inner.pin_nets.chunk_arc(2).unwrap(),
            snap2.inner.pin_nets.chunk_arc(2).unwrap()
        ));

        // snap1 remains completely intact at its original revision.
        assert_ne!(snap1.net_of_pin(r0_id, 1), snap1.net_of_pin(r1_id, 0));
        assert_eq!(snap2.net_of_pin(r0_id, 1), snap2.net_of_pin(r1_id, 0));
        assert_eq!(
            snap2.net_of_pin(r0_id, 1).unwrap().revision(),
            snap2.revision()
        );
        assert_eq!(
            snap1.net_of_pin(r0_id, 1).unwrap().revision(),
            snap1.revision()
        );

        store.with_circuit(|c| assert_snapshot_equals_circuit(&snap2, c));
    }

    #[test]
    fn multithreaded_readers_see_consistent_single_revision_during_concurrent_edits() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();

        let r1 = place_resistor(&mut doc, &symbols, pt(0, 0), "R1", "1k");
        let r2 = place_resistor(&mut doc, &symbols, pt(10, 0), "R2", "2k");
        let r3 = place_resistor(&mut doc, &symbols, pt(20, 0), "R3", "3k");
        let gnd = place_part(&mut doc, &symbols, "Ground-COM-General", pt(-2, 10), "", "");
        let p_r1_1 = doc.pins(r1).unwrap()[0];
        let p_r1_2 = doc.pins(r1).unwrap()[1];
        let p_r2_1 = doc.pins(r2).unwrap()[0];
        let p_r2_2 = doc.pins(r2).unwrap()[1];
        let p_r3_1 = doc.pins(r3).unwrap()[0];
        let p_gnd = doc.pins(gnd).unwrap()[0];
        if p_r1_1.x == p_gnd.x || p_r1_1.y == p_gnd.y {
            add_wire(&mut doc, p_r1_1, p_gnd);
        } else {
            let elbow = Pt {
                x: p_r1_1.x,
                y: p_gnd.y,
            };
            doc.apply(Command::AddWires(vec![
                Wire {
                    a: p_r1_1,
                    b: elbow,
                },
                Wire { a: elbow, b: p_gnd },
            ]))
            .unwrap();
        }
        add_label(&mut doc, p_r1_1, "GND");
        let initial_wire = add_wire(&mut doc, p_r1_2, p_r2_1);

        let store = Arc::new(SnapshotStore::build(&doc, &symbols));
        let held_initial = store.snapshot();
        let initial_rev = held_initial.revision();
        assert_snapshot_self_consistent(&held_initial);

        let reader_count = 4;
        let start = Arc::new(Barrier::new(reader_count + 1));
        let done = Arc::new(AtomicBool::new(false));
        let total_reads = Arc::new(AtomicUsize::new(0));

        let mut handles = Vec::with_capacity(reader_count);
        for _ in 0..reader_count {
            let reader = store.reader();
            let start_c = Arc::clone(&start);
            let done_c = Arc::clone(&done);
            let reads_c = Arc::clone(&total_reads);
            handles.push(thread::spawn(move || {
                start_c.wait();
                let mut last_rev = 0u64;
                let mut local_reads = 0usize;
                let mut distinct_revs = 0usize;
                while !done_c.load(Ordering::Acquire) || local_reads < 64 {
                    let snap = reader.snapshot();
                    let rev = snap.revision();
                    assert!(
                        rev >= last_rev,
                        "snapshot revision went backwards: {rev} < {last_rev}"
                    );
                    if rev > last_rev {
                        distinct_revs += 1;
                        last_rev = rev;
                    }
                    assert_snapshot_self_consistent(&snap);
                    local_reads += 1;
                }
                reads_c.fetch_add(local_reads, Ordering::Relaxed);
                (last_rev, distinct_revs)
            }));
        }

        // Writer thread performs 120 real document mutations (wires, labels, renames, moves,
        // placements, deletes, undos, redos) while readers concurrently read snapshots.
        let mut live_wire = Some(initial_wire);
        let mut live_label: Option<LabelId> = None;
        let mut extra_part: Option<PartId> = None;

        start.wait();
        for step in 0..120usize {
            let change = match step % 6 {
                0 => {
                    if let Some(wid) = live_wire.take() {
                        doc.apply(Command::Delete {
                            items: vec![ItemId::Wire(wid)],
                            with_wires: false,
                        })
                        .unwrap()
                    } else {
                        let c = doc
                            .apply(Command::AddWires(vec![Wire {
                                a: p_r1_2,
                                b: p_r2_1,
                            }]))
                            .unwrap();
                        if let [ItemId::Wire(wid), ..] = c.added[..] {
                            live_wire = Some(wid);
                        }
                        c
                    }
                }
                1 => {
                    if let Some(lid) = live_label.take() {
                        doc.apply(Command::Delete {
                            items: vec![ItemId::Label(lid)],
                            with_wires: false,
                        })
                        .unwrap()
                    } else {
                        let c = doc
                            .apply(Command::AddLabel(Label {
                                at: p_r2_2,
                                text: Arc::from(format!("SIG_{}", step % 5)),
                            }))
                            .unwrap();
                        if let [ItemId::Label(lid)] = c.added[..] {
                            live_label = Some(lid);
                        }
                        c
                    }
                }
                2 => doc
                    .apply(Command::SetText {
                        item: ItemId::Part(r3),
                        field: TextField::Designator,
                        text: Arc::from(format!("R{}", 3 + (step % 4))),
                    })
                    .unwrap(),
                3 => {
                    if let Some(pid) = extra_part.take() {
                        doc.apply(Command::Delete {
                            items: vec![ItemId::Part(pid)],
                            with_wires: false,
                        })
                        .unwrap()
                    } else {
                        let sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
                        let c = doc
                            .apply(Command::PlacePart {
                                part: Part {
                                    symbol: sym,
                                    at: pt(30, (step as i32 % 4) * 6),
                                    orient: Orient::IDENTITY,
                                    designator: Arc::from("R99"),
                                    value: Arc::from("4.7k"),
                                },
                                local_pins: vec![pt(-2, 0), pt(2, 0)],
                                local_bounds: Rect::new(pt(-2, -1), pt(2, 1)).unwrap(),
                                def: PlaceDef::Unmodelled,
                                params: Params::new(),
                            })
                            .unwrap();
                        if let [ItemId::Part(pid)] = c.added[..] {
                            extra_part = Some(pid);
                        }
                        c
                    }
                }
                4 => {
                    let c = doc
                        .apply(Command::AddWires(vec![Wire {
                            a: p_r2_2,
                            b: p_r3_1,
                        }]))
                        .unwrap();
                    store.update(&doc, &symbols, &c);
                    doc.undo().expect("undo wire")
                }
                _ => doc
                    .apply(Command::SetText {
                        item: ItemId::Part(r2),
                        field: TextField::Value,
                        text: Arc::from(format!("{}k", 2 + (step % 3))),
                    })
                    .unwrap(),
            };
            store.update(&doc, &symbols, &change);
        }

        let final_rev = doc.revision();
        assert!(final_rev > initial_rev + 100);
        done.store(true, Ordering::Release);

        for h in handles {
            let (last_rev, _distinct) = h.join().expect("reader thread did not panic");
            assert!(last_rev <= final_rev);
        }
        assert!(total_reads.load(Ordering::Relaxed) >= 256);

        // Final snapshot matches live circuit and fresh rebuild semantically.
        let final_snap = store.snapshot();
        assert_eq!(final_snap.revision(), final_rev);
        store.with_circuit(|c| assert_snapshot_equals_circuit(&final_snap, c));
        let rebuilt = Circuit::build(&doc, &symbols);
        assert_snapshot_semantically_equals_rebuild(&final_snap, &rebuilt);

        // The snapshot held since before the 120 edits is still completely unchanged.
        assert_eq!(held_initial.revision(), initial_rev);
        assert_eq!(held_initial.part_count(), 4);
        assert_eq!(
            held_initial.net_of_pin(r1, 1),
            held_initial.net_of_pin(r2, 0)
        );
        assert_snapshot_self_consistent(&held_initial);
    }

    #[test]
    fn replace_resets_publisher_even_on_same_lineage_and_build_id() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let r1 = place_resistor(&mut doc, &symbols, pt(0, 0), "R1", "1k");
        let base_circuit = Circuit::build(&doc, &symbols);

        let mut forked_a = base_circuit.clone();
        let mut doc_a = doc.fork();
        let c_a = doc_a
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Value,
                text: Arc::from("ALPHA_VAL"),
            })
            .unwrap();
        assert!(forked_a.update_preview(&doc_a, &symbols, &c_a));

        let mut forked_b = base_circuit;
        let mut doc_b = doc.fork();
        let c_b = doc_b
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Value,
                text: Arc::from("BETA_VAL"),
            })
            .unwrap();
        assert!(forked_b.update_preview(&doc_b, &symbols, &c_b));

        // Same lineage, same revision, same build_id, same interner length — different values!
        assert_eq!(forked_a.lineage(), forked_b.lineage());
        assert_eq!(forked_a.revision(), forked_b.revision());
        assert_eq!(forked_a.build_id, forked_b.build_id);
        assert_eq!(forked_a.interner().len(), forked_b.interner().len());

        let store = SnapshotStore::new(forked_a);
        let snap_a = store.snapshot();
        assert_eq!(snap_a.part_value(snap_a.part_row(r1).unwrap()), "ALPHA_VAL");

        store.replace(forked_b);
        let snap_b = store.snapshot();
        assert_eq!(snap_b.part_value(snap_b.part_row(r1).unwrap()), "BETA_VAL");
    }

    #[test]
    #[should_panic(expected = "out of bounds")]
    fn chunked_column_slice_panics_out_of_bounds() {
        let col = ChunkedColumn::<u8>::empty();
        let _ = col.slice(0, 1);
    }

    #[test]
    #[should_panic(expected = "out of bounds")]
    fn chunked_column_slice_panics_on_overflow() {
        let (col, _) = ChunkedColumn::publish(None, &[1u8, 2, 3]);
        let _ = col.slice(usize::MAX, 1);
    }

    #[derive(Debug, Clone)]
    enum RandOp {
        Place { gx: i8, gy: i8, des: u8, val: u8 },
        Wire { a: usize, b: usize },
        Label { at_part: usize, pin: bool, text: u8 },
        Rename { target: usize, des: u8 },
        SetValue { target: usize, val: u8 },
        MovePart { target: usize, dy: i8 },
        DeletePart { target: usize },
        Undo,
        Redo,
        ReadSnapshot,
    }

    fn rand_op_strategy() -> impl Strategy<Value = RandOp> {
        prop_oneof![
            3 => (0i8..12, 0i8..12, 0u8..8, 0u8..5).prop_map(|(gx, gy, des, val)| RandOp::Place { gx, gy, des, val }),
            3 => (0usize..16, 0usize..16).prop_map(|(a, b)| RandOp::Wire { a, b }),
            2 => (0usize..16, any::<bool>(), 0u8..5).prop_map(|(at_part, pin, text)| RandOp::Label { at_part, pin, text }),
            2 => (0usize..16, 0u8..8).prop_map(|(target, des)| RandOp::Rename { target, des }),
            2 => (0usize..16, 0u8..5).prop_map(|(target, val)| RandOp::SetValue { target, val }),
            2 => (0usize..16, -2i8..=2).prop_map(|(target, dy)| RandOp::MovePart { target, dy }),
            1 => (0usize..16).prop_map(|target| RandOp::DeletePart { target }),
            2 => Just(RandOp::Undo),
            1 => Just(RandOp::Redo),
            3 => Just(RandOp::ReadSnapshot),
        ]
    }

    fn remap_handle(
        handle: &str,
        part_map: &BTreeMap<PartId, PartId>,
        label_map: &BTreeMap<LabelId, LabelId>,
        wire_map: &BTreeMap<WireId, WireId>,
    ) -> String {
        if let Some(rest) = handle.strip_prefix("part:") {
            if let Some((pid_s, pin_s)) = rest.split_once('#')
                && let Ok(raw) = pid_s.parse::<u32>()
            {
                let mapped = part_map.get(&PartId(raw)).copied().unwrap_or(PartId(raw));
                return format!("part:{}#{pin_s}", mapped.0);
            }
            if let Some((pid_s, pin_s)) = rest.split_once('.')
                && let Ok(raw) = pid_s.parse::<u32>()
            {
                let mapped = part_map.get(&PartId(raw)).copied().unwrap_or(PartId(raw));
                return format!("part:{}.{pin_s}", mapped.0);
            }
            if let Ok(raw) = rest.parse::<u32>() {
                let mapped = part_map.get(&PartId(raw)).copied().unwrap_or(PartId(raw));
                return format!("part:{}", mapped.0);
            }
        } else if let Some(rest) = handle.strip_prefix("label:")
            && let Ok(raw) = rest.parse::<u32>()
        {
            let mapped = label_map
                .get(&LabelId(raw))
                .copied()
                .unwrap_or(LabelId(raw));
            return format!("label:{}", mapped.0);
        } else if let Some(rest) = handle.strip_prefix("net:pin:")
            && let Some((pid_s, pin_s)) = rest.split_once('.')
            && let Ok(raw) = pid_s.parse::<u32>()
        {
            let mapped = part_map.get(&PartId(raw)).copied().unwrap_or(PartId(raw));
            return format!("net:pin:{}.{pin_s}", mapped.0);
        } else if let Some(rest) = handle.strip_prefix("net:wire:")
            && let Ok(raw) = rest.parse::<u32>()
        {
            let mapped = wire_map.get(&WireId(raw)).copied().unwrap_or(WireId(raw));
            return format!("net:wire:{}", mapped.0);
        }
        handle.to_owned()
    }

    fn remap_key(
        key: &CircuitKey,
        part_map: &BTreeMap<PartId, PartId>,
        wire_map: &BTreeMap<WireId, WireId>,
    ) -> CircuitKey {
        match key {
            CircuitKey::Label(s) => CircuitKey::Label(Arc::clone(s)),
            CircuitKey::Pin { part, pin } => CircuitKey::Pin {
                part: part_map.get(part).copied().unwrap_or(*part),
                pin: *pin,
            },
            CircuitKey::Wire(w) => CircuitKey::Wire(wire_map.get(w).copied().unwrap_or(*w)),
        }
    }

    fn remap_display_name(name: &str, wire_map: &BTreeMap<WireId, WireId>) -> String {
        if let Some(rest) = name.strip_prefix("N(wire:")
            && let Some(id_s) = rest.strip_suffix(')')
            && let Ok(raw) = id_s.parse::<u32>()
        {
            let mapped = wire_map.get(&WireId(raw)).copied().unwrap_or(WireId(raw));
            return format!("N(wire:{})", mapped.0);
        }
        name.to_owned()
    }

    fn remap_ground(
        ev: GroundEvidence,
        part_map: &BTreeMap<PartId, PartId>,
        label_map: &BTreeMap<LabelId, LabelId>,
    ) -> GroundEvidence {
        match ev {
            GroundEvidence::GroundSymbol(p) => {
                GroundEvidence::GroundSymbol(part_map.get(&p).copied().unwrap_or(p))
            }
            GroundEvidence::ZeroLabel(l) => {
                GroundEvidence::ZeroLabel(label_map.get(&l).copied().unwrap_or(l))
            }
        }
    }

    fn remap_findings(
        findings: ChunkedSlice<'_, FindingItem>,
        part_map: &BTreeMap<PartId, PartId>,
        label_map: &BTreeMap<LabelId, LabelId>,
        wire_map: &BTreeMap<WireId, WireId>,
    ) -> Vec<FindingItem> {
        findings
            .iter()
            .map(|f| FindingItem {
                id: f.id.clone(),
                tier: f.tier,
                severity: f.severity,
                evidence: f.evidence,
                handles: f
                    .handles
                    .iter()
                    .map(|h| remap_handle(h, part_map, label_map, wire_map))
                    .collect(),
            })
            .collect()
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        /// CINV2: across random edit/undo/redo sequences, EVERY intermediate revision published
        /// by `SnapshotStore` (and every lazy multi-edit publication) equals both the
        /// incrementally updated `Circuit` and a fresh `Circuit::build` on the same document.
        #[test]
        fn cinv2_lazy_snapshots_match_incremental_and_rebuild(
            ops in prop::collection::vec(rand_op_strategy(), 1..40),
        ) {
            let symbols = SymbolLibrary::builtin();
            let mut doc = Doc::new();
            let step_store = SnapshotStore::build(&doc, &symbols);
            let step_reader = step_store.reader();
            let lazy_store = SnapshotStore::build(&doc, &symbols);
            let lazy_reader = lazy_store.reader();
            let follow = omnia_doc::prefs::FollowPolicy::new(false, 10, false).unwrap();
            let labels = ["VCC", "GND", "SIG", "0", "CLK"];
            let vals = ["1k", "10k", "4.7k", "100n", "not_a_val"];
            let desigs = ["R1", "R2", "R3", "R3", "R10", "R20", "", "r1"];

            for op in ops {
                let parts: Vec<PartId> = doc.parts().map(|(id, _)| id).collect();
                let maybe_change = match op {
                    RandOp::Place { gx, gy, des, val } => {
                        let sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
                        doc.apply(Command::PlacePart {
                            part: Part {
                                symbol: sym,
                                at: pt(i32::from(gx) * 6, i32::from(gy) * 4),
                                orient: Orient::IDENTITY,
                                designator: Arc::from(desigs[des as usize % desigs.len()]),
                                value: Arc::from(vals[val as usize % vals.len()]),
                            },
                            local_pins: vec![pt(-2, 0), pt(2, 0)],
                            local_bounds: Rect::new(pt(-2, -1), pt(2, 1)).unwrap(),
                            def: PlaceDef::Unmodelled,
                            params: Params::new(),
                        }).ok()
                    }
                    RandOp::Wire { a, b } if parts.len() >= 2 => {
                        let pa = parts[a % parts.len()];
                        let pb = parts[b % parts.len()];
                        let p1 = doc.pins(pa).unwrap()[1];
                        let p2 = doc.pins(pb).unwrap()[0];
                        if p1 == p2 {
                            None
                        } else if p1.x == p2.x || p1.y == p2.y {
                            doc.apply(Command::AddWires(vec![Wire { a: p1, b: p2 }])).ok()
                        } else {
                            let elbow = Pt { x: p2.x, y: p1.y };
                            doc.apply(Command::AddWires(vec![
                                Wire { a: p1, b: elbow },
                                Wire { a: elbow, b: p2 },
                            ]))
                            .ok()
                        }
                    }
                    RandOp::Label { at_part, pin, text } if !parts.is_empty() => {
                        let p = parts[at_part % parts.len()];
                        let at = doc.pins(p).unwrap()[usize::from(pin)];
                        doc.apply(Command::AddLabel(Label {
                            at,
                            text: Arc::from(labels[text as usize % labels.len()]),
                        })).ok()
                    }
                    RandOp::Rename { target, des } if !parts.is_empty() => {
                        let p = parts[target % parts.len()];
                        doc.apply(Command::SetText {
                            item: ItemId::Part(p),
                            field: TextField::Designator,
                            text: Arc::from(desigs[des as usize % desigs.len()]),
                        }).ok()
                    }
                    RandOp::SetValue { target, val } if !parts.is_empty() => {
                        let p = parts[target % parts.len()];
                        doc.apply(Command::SetText {
                            item: ItemId::Part(p),
                            field: TextField::Value,
                            text: Arc::from(vals[val as usize % vals.len()]),
                        }).ok()
                    }
                    RandOp::MovePart { target, dy } if !parts.is_empty() && dy != 0 => {
                        let p = parts[target % parts.len()];
                        doc.apply(Command::Move {
                            follow,
                            items: vec![ItemId::Part(p)],
                            delta: pt(0, i32::from(dy)),
                        }).ok()
                    }
                    RandOp::DeletePart { target } if !parts.is_empty() => {
                        let p = parts[target % parts.len()];
                        doc.apply(Command::Delete {
                            items: vec![ItemId::Part(p)],
                            with_wires: false,
                        })
                        .ok()
                    }
                    RandOp::Undo => doc.undo(),
                    RandOp::Redo => doc.redo(),
                    RandOp::ReadSnapshot => {
                        let lazy_snap = lazy_reader.snapshot();
                        let fresh = Circuit::build(&doc, &symbols);
                        lazy_store.with_circuit(|c| assert_snapshot_equals_circuit(&lazy_snap, c));
                        assert_snapshot_semantically_equals_rebuild(&lazy_snap, &fresh);
                        assert_snapshot_self_consistent(&lazy_snap);
                        None
                    }
                    _ => None,
                };
                if let Some(change) = maybe_change {
                    step_store.update(&doc, &symbols, &change);
                    lazy_store.update(&doc, &symbols, &change);

                    // Verify EVERY intermediate revision (CINV2) on `step_store`.
                    let step_snap = step_reader.snapshot();
                    let fresh = Circuit::build(&doc, &symbols);
                    step_store.with_circuit(|c| assert_snapshot_equals_circuit(&step_snap, c));
                    assert_snapshot_semantically_equals_rebuild(&step_snap, &fresh);
                    assert_snapshot_self_consistent(&step_snap);
                }
            }

            let final_lazy = lazy_reader.snapshot();
            let fresh = Circuit::build(&doc, &symbols);
            lazy_store.with_circuit(|c| assert_snapshot_equals_circuit(&final_lazy, c));
            assert_snapshot_semantically_equals_rebuild(&final_lazy, &fresh);
            assert_snapshot_self_consistent(&final_lazy);
        }

        /// CINV3: rebuilding a random multi-part/wire/label/ground/island circuit in arbitrary
        /// shuffled insertion orders yields identical snapshots (remapped keys, CD18 net/pin/label/
        /// ground member order, and remapped finding handles).
        #[test]
        fn cinv3_snapshot_order_invariance_under_shuffled_insertion(
            part_specs in prop::collection::vec((0u8..7, 0u8..5, any::<bool>()), 3..10),
            wire_pairs in prop::collection::vec((0usize..10, 0usize..10), 1..8),
            label_specs in prop::collection::vec((0usize..10, any::<bool>(), 0u8..6), 1..7),
            shuffle_seed in any::<u64>(),
        ) {
            let symbols = SymbolLibrary::builtin();
            let desigs = ["R1", "R2", "R3", "R3", "R10", "", "r1"];
            let vals = ["1k", "2k", "10k", "4.7k", "bad_val"];
            let label_texts = ["VCC", "V3V3", "GND", "0", "SIG", "vcc"];

            // Build `doc_a`, then rebuild `doc_b` from `doc_a`'s exact normalized items inserted
            // in shuffled order (`CINV3`).
            let n = part_specs.len();
            let mut edge_specs: Vec<(Pt, Pt)> = Vec::new();
            for &(a_idx, b_idx) in &wire_pairs {
                let ia = a_idx % n;
                let ib = b_idx % n;
                if ia == ib {
                    continue;
                }
                let ax = (ia as i32) * 10 + 2;
                let ay = (ia as i32) * 6;
                let bx = (ib as i32) * 10 - 2;
                let by = (ib as i32) * 6;
                let p1 = pt(ax, ay);
                let p2 = pt(bx, by);
                if p1.x == p2.x || p1.y == p2.y {
                    edge_specs.push((p1, p2));
                } else {
                    let elbow = Pt { x: p2.x, y: p1.y };
                    edge_specs.push((p1, elbow));
                    edge_specs.push((elbow, p2));
                }
            }
            let island_origin = pt(-20, -20);
            edge_specs.push((island_origin, pt(-20, -16)));
            edge_specs.push((island_origin, pt(-16, -20)));

            let mut label_items: Vec<(Pt, &'static str)> = Vec::new();
            for &(p_idx, is_pin1, text_idx) in &label_specs {
                let i = p_idx % n;
                let is_gnd = part_specs[i].2;
                let px = if is_gnd {
                    (i as i32) * 10
                } else if is_pin1 {
                    (i as i32) * 10 + 2
                } else {
                    (i as i32) * 10 - 2
                };
                let py = (i as i32) * 6;
                label_items.push((pt(px, py), label_texts[text_idx as usize % label_texts.len()]));
            }

            let mut doc_a = Doc::new();
            for (i, &(des_i, val_i, is_gnd)) in part_specs.iter().enumerate() {
                let pos = pt((i as i32) * 10, (i as i32) * 6);
                if is_gnd {
                    place_part(&mut doc_a, &symbols, "Ground-COM-General", pos, "", "");
                } else {
                    place_resistor(
                        &mut doc_a,
                        &symbols,
                        pos,
                        desigs[des_i as usize % desigs.len()],
                        vals[val_i as usize % vals.len()],
                    );
                }
            }
            for &(a, b) in &edge_specs {
                if a != b {
                    let _ = doc_a.apply(Command::AddWires(vec![Wire { a, b }]));
                }
            }
            for &(at, text) in &label_items {
                let _ = doc_a.apply(Command::AddLabel(Label {
                    at,
                    text: Arc::from(text),
                }));
            }

            let mut rng = shuffle_seed ^ 0x9e37_79b9_7f4a_7c15;
            let mut next_rand = || -> usize {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                rng as usize
            };
            let mut shuf_parts: Vec<PartId> = doc_a.parts().map(|(id, _)| id).collect();
            for i in (1..shuf_parts.len()).rev() {
                let j = next_rand() % (i + 1);
                shuf_parts.swap(i, j);
            }
            let mut shuf_wires: Vec<Wire> = doc_a.wires().map(|(_, &w)| w).collect();
            for i in (1..shuf_wires.len()).rev() {
                let j = next_rand() % (i + 1);
                shuf_wires.swap(i, j);
            }
            let mut shuf_labels: Vec<Label> = doc_a.labels().map(|(_, l)| l.clone()).collect();
            for i in (1..shuf_labels.len()).rev() {
                let j = next_rand() % (i + 1);
                shuf_labels.swap(i, j);
            }

            let mut doc_b = Doc::new();
            for pid in shuf_parts {
                let p = doc_a.part(pid).unwrap().clone();
                let local_pins: Vec<Pt> = doc_a
                    .pins(pid)
                    .unwrap()
                    .iter()
                    .map(|pin| Pt {
                        x: pin.x - p.at.x,
                        y: pin.y - p.at.y,
                    })
                    .collect();
                let body = doc_a.part_body(pid).unwrap();
                let local_bounds = Rect::new(
                    Pt {
                        x: body.min.x - p.at.x,
                        y: body.min.y - p.at.y,
                    },
                    Pt {
                        x: body.max.x - p.at.x,
                        y: body.max.y - p.at.y,
                    },
                )
                .unwrap();
                doc_b
                    .apply(Command::PlacePart {
                        part: p,
                        local_pins,
                        local_bounds,
                        def: PlaceDef::Unmodelled,
                        params: Params::new(),
                    })
                    .unwrap();
            }
            for w in shuf_wires {
                doc_b.apply(Command::AddWires(vec![w])).unwrap();
            }
            for l in shuf_labels {
                doc_b.apply(Command::AddLabel(l)).unwrap();
            }

            let snap_a = SnapshotStore::build(&doc_a, &symbols).snapshot();
            let snap_b = SnapshotStore::build(&doc_b, &symbols).snapshot();

            // Build deterministic CINV3 id mappings (ascending id within indistinguishable groups).
            let mut parts_a: Vec<((i32, i32, String, String), PartId)> = doc_a
                .parts()
                .map(|(id, p)| ((p.at.x, p.at.y, p.designator.to_string(), p.value.to_string()), id))
                .collect();
            let mut parts_b: Vec<((i32, i32, String, String), PartId)> = doc_b
                .parts()
                .map(|(id, p)| ((p.at.x, p.at.y, p.designator.to_string(), p.value.to_string()), id))
                .collect();
            parts_a.sort();
            parts_b.sort();
            let part_map: BTreeMap<PartId, PartId> = parts_b
                .iter()
                .zip(parts_a.iter())
                .map(|((_, id_b), (_, id_a))| (*id_b, *id_a))
                .collect();

            let mut lbls_a: Vec<((i32, i32, String), LabelId)> = doc_a
                .labels()
                .map(|(id, l)| ((l.at.x, l.at.y, l.text.to_string()), id))
                .collect();
            let mut lbls_b: Vec<((i32, i32, String), LabelId)> = doc_b
                .labels()
                .map(|(id, l)| ((l.at.x, l.at.y, l.text.to_string()), id))
                .collect();
            lbls_a.sort();
            lbls_b.sort();
            let label_map: BTreeMap<LabelId, LabelId> = lbls_b
                .iter()
                .zip(lbls_a.iter())
                .map(|((_, id_b), (_, id_a))| (*id_b, *id_a))
                .collect();

            let norm_wire = |w: Wire| -> ((i32, i32), (i32, i32)) {
                let a = (w.a.x, w.a.y);
                let b = (w.b.x, w.b.y);
                if a <= b { (a, b) } else { (b, a) }
            };
            let mut wires_a: Vec<_> =
                doc_a.wires().map(|(id, &w)| (norm_wire(w), id)).collect();
            let mut wires_b: Vec<_> =
                doc_b.wires().map(|(id, &w)| (norm_wire(w), id)).collect();
            wires_a.sort();
            wires_b.sort();
            let wire_map: BTreeMap<WireId, WireId> = wires_b
                .iter()
                .zip(wires_a.iter())
                .map(|((_, id_b), (_, id_a))| (*id_b, *id_a))
                .collect();

            assert_eq!(snap_a.part_count(), snap_b.part_count());
            assert_eq!(snap_a.pin_count(), snap_b.pin_count());
            assert_eq!(snap_a.net_count(), snap_b.net_count());
            assert_eq!(snap_a.finding_tier_counts(), snap_b.finding_tier_counts());

            // Compare nets in exact CD18 net order: remapped key, display name, candidates, kind,
            // evidence, flags, remapped member pins in CD18 pin order, remapped labels in CD18
            // label order, and remapped declared ground evidence.
            let nets_a: Vec<_> = snap_a
                .net_rows()
                .map(|r| {
                    (
                        snap_a.net_key(r).clone(),
                        snap_a.net_display_name(r).to_owned(),
                        snap_a
                            .net_candidate_names(r)
                            .map(str::to_owned)
                            .collect::<Vec<_>>(),
                        snap_a.net_kind(r),
                        snap_a.net_kind_evidence(r),
                        snap_a.net_flags(r),
                        snap_a.net_pins(r).to_vec(),
                        snap_a.net_labels(r).to_vec(),
                        snap_a.net_ground_evidence(r).to_vec(),
                    )
                })
                .collect();
            let nets_b: Vec<_> = snap_b
                .net_rows()
                .map(|r| {
                    (
                        remap_key(snap_b.net_key(r), &part_map, &wire_map),
                        remap_display_name(snap_b.net_display_name(r), &wire_map),
                        snap_b
                            .net_candidate_names(r)
                            .map(str::to_owned)
                            .collect::<Vec<_>>(),
                        snap_b.net_kind(r),
                        snap_b.net_kind_evidence(r),
                        snap_b.net_flags(r),
                        snap_b
                            .net_pins(r)
                            .iter()
                            .map(|&(p, idx)| (part_map[&p], idx))
                            .collect::<Vec<_>>(),
                        snap_b
                            .net_labels(r)
                            .iter()
                            .map(|l| label_map[l])
                            .collect::<Vec<_>>(),
                        snap_b
                            .net_ground_evidence(r)
                            .iter()
                            .map(|&g| remap_ground(g, &part_map, &label_map))
                            .collect::<Vec<_>>(),
                    )
                })
                .collect();
            assert_eq!(nets_a, nets_b);

            // Compare part metadata and `part_body` across mapped parts.
            let mut part_summary_a: BTreeMap<PartId, _> = BTreeMap::new();
            for row in snap_a.part_rows() {
                let pid = snap_a.part_id(row);
                let pins: Vec<_> = snap_a
                    .part_pin_rows(row)
                    .map(|pr| {
                        (
                            snap_a.pin_index(pr),
                            snap_a.pin_position(pr),
                            snap_a.net_key(snap_a.pin_net_row(pr)).clone(),
                        )
                    })
                    .collect();
                part_summary_a.insert(
                    pid,
                    (
                        snap_a.part_designator(row).to_owned(),
                        snap_a.part_value(row).to_owned(),
                        snap_a.part_symbol(row),
                        snap_a.part_symbol_class(row),
                        snap_a.part_body(row),
                        pins,
                    ),
                );
            }
            let mut part_summary_b: BTreeMap<PartId, _> = BTreeMap::new();
            for row in snap_b.part_rows() {
                let mapped_pid = part_map[&snap_b.part_id(row)];
                let pins: Vec<_> = snap_b
                    .part_pin_rows(row)
                    .map(|pr| {
                        (
                            snap_b.pin_index(pr),
                            snap_b.pin_position(pr),
                            remap_key(
                                snap_b.net_key(snap_b.pin_net_row(pr)),
                                &part_map,
                                &wire_map,
                            ),
                        )
                    })
                    .collect();
                part_summary_b.insert(
                    mapped_pid,
                    (
                        snap_b.part_designator(row).to_owned(),
                        snap_b.part_value(row).to_owned(),
                        snap_b.part_symbol(row),
                        snap_b.part_symbol_class(row),
                        snap_b.part_body(row),
                        pins,
                    ),
                );
            }
            assert_eq!(part_summary_a, part_summary_b);

            // Compare ordered `nets_by_name` lookups for every display and candidate name from
            // BOTH sides, including remapped `N(wire:<id>)` wire-island display names.
            let wire_map_a_to_b: BTreeMap<WireId, WireId> =
                wire_map.iter().map(|(&id_b, &id_a)| (id_a, id_b)).collect();
            let mut canonical_names: std::collections::BTreeSet<String> =
                std::collections::BTreeSet::new();
            for r in snap_a.net_rows() {
                canonical_names.insert(snap_a.net_display_name(r).to_owned());
                for cand in snap_a.net_candidate_names(r) {
                    canonical_names.insert(cand.to_owned());
                }
            }
            for r in snap_b.net_rows() {
                canonical_names.insert(remap_display_name(snap_b.net_display_name(r), &wire_map));
                for cand in snap_b.net_candidate_names(r) {
                    canonical_names.insert(cand.to_owned());
                }
            }
            for name_a in &canonical_names {
                let name_b = remap_display_name(name_a, &wire_map_a_to_b);
                let by_name_a: Vec<CircuitKey> = snap_a
                    .nets_by_name(name_a)
                    .iter()
                    .map(|&r| snap_a.net_key(r).clone())
                    .collect();
                let by_name_b: Vec<CircuitKey> = snap_b
                    .nets_by_name(&name_b)
                    .iter()
                    .map(|&r| remap_key(snap_b.net_key(r), &part_map, &wire_map))
                    .collect();
                assert_eq!(
                    by_name_a, by_name_b,
                    "nets_by_name mismatch for {name_a:?} / {name_b:?}"
                );
            }

            // Compare all findings (Tier 0, Tier 1, All) with remapped id-bearing handles.
            assert_eq!(
                snap_a.tier0_findings().to_vec(),
                remap_findings(snap_b.tier0_findings(), &part_map, &label_map, &wire_map)
            );
            assert_eq!(
                snap_a.tier1_findings().to_vec(),
                remap_findings(snap_b.tier1_findings(), &part_map, &label_map, &wire_map)
            );
            assert_eq!(
                snap_a.all_findings().to_vec(),
                remap_findings(snap_b.all_findings(), &part_map, &label_map, &wire_map)
            );
        }
    }

    #[test]
    fn snapshot_preserves_roles_tier1_candidates_ground_freshness_and_noop_fast_path() {
        use omnia_doc::{EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding, PinRole as DocPinRole};

        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();

        let sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
        let local_pins = vec![pt(-2, 0), pt(2, 0)];
        let local_bounds = Rect::new(pt(-2, -1), pt(2, 1)).unwrap();
        let def = EmbeddedPartDef {
            source_id: Arc::from("test-buf"),
            content_hash: Some([0x42; 32]),
            name: Arc::from("Test Buffer"),
            category: Arc::from("test"),
            description: Arc::from(""),
            designator_prefix: Arc::from("U"),
            symbol: sym,
            local_pins: local_pins.clone(),
            local_bounds,
            pins: vec![
                EmbeddedPin {
                    number: Arc::from("1"),
                    name: Arc::from("IN"),
                    role: DocPinRole::Input,
                },
                EmbeddedPin {
                    number: Arc::from("2"),
                    name: Arc::from("NC"),
                    role: DocPinRole::NoConnect,
                },
            ],
            params: vec![],
            primary_param: None,
            sim: EmbeddedSimBinding::None,
        };
        let u1_change = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: sym,
                    at: pt(0, 0),
                    orient: Orient::IDENTITY,
                    designator: Arc::from("U1"),
                    value: Arc::from("BUF"),
                },
                local_pins,
                local_bounds,
                def: PlaceDef::Embed(Arc::new(def)),
                params: Params::new(),
            })
            .unwrap();
        let u1 = match u1_change.added[..] {
            [ItemId::Part(id)] => id,
            ref other => panic!("expected Part, got {other:?}"),
        };
        let r1 = place_resistor(&mut doc, &symbols, pt(10, 0), "R1", "1k");
        let p_u1_nc = doc.pins(u1).unwrap()[1];
        let p_r1_1 = doc.pins(r1).unwrap()[0];
        let p_r1_2 = doc.pins(r1).unwrap()[1];
        add_wire(&mut doc, p_u1_nc, p_r1_1);
        add_label(&mut doc, p_r1_1, "V3V3");
        add_label(&mut doc, p_r1_1, "VCC");
        let zero_lbl = add_label(&mut doc, p_r1_2, "0");

        let store = SnapshotStore::build(&doc, &symbols);
        let snap = store.snapshot();
        assert!(snap.check_fresh(&doc).is_ok());

        // Pin names, roles, and Tier 1 findings (`input.undriven` + `pin.no_connect_wired`).
        let pin_in = snap.pin_row(u1, 0).unwrap();
        let pin_nc = snap.pin_row(u1, 1).unwrap();
        assert_eq!(snap.pin_name(pin_in), Some("IN"));
        assert_eq!(snap.pin_role(pin_in), PinRole::Input);
        assert_eq!(snap.pin_name(pin_nc), Some("NC"));
        assert_eq!(snap.pin_role(pin_nc), PinRole::NoConnect);
        assert!(
            snap.tier1_findings()
                .iter()
                .any(|f| f.id == "input.undriven")
        );
        assert!(
            snap.tier1_findings()
                .iter()
                .any(|f| f.id == "pin.no_connect_wired")
        );

        // Candidate names and declared ground evidence.
        let v3v3_net = snap.net_of_pin(r1, 0).unwrap().row();
        assert_eq!(snap.net_display_name(v3v3_net), "V3V3");
        let cands: Vec<&str> = snap.net_candidate_names(v3v3_net).collect();
        assert_eq!(cands, vec!["VCC"]);

        let gnd_net = snap.net_of_pin(r1, 1).unwrap().row();
        assert!(snap.net_is_ground_reference(gnd_net));
        assert!(snap.net_is_hub(gnd_net));
        assert_eq!(
            snap.net_ground_evidence(gnd_net),
            &[GroundEvidence::ZeroLabel(zero_lbl)][..]
        );

        // Validated no-op edit keeps the exact published snapshot on the fast path.
        let noop = doc
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Value,
                text: Arc::from("1k"),
            })
            .unwrap();
        store.update(&doc, &symbols, &noop);
        let snap_after_noop = store.snapshot();
        assert!(snap.ptr_eq(&snap_after_noop));
        assert!(!store.last_stats().published);

        // Cross-fork at the exact same revision fails `check_fresh` with lineage mismatch.
        let fork = doc.fork();
        assert_eq!(fork.revision(), snap.revision());
        let stale = snap.check_fresh(&fork).unwrap_err();
        assert_ne!(stale.circuit_lineage, stale.doc_lineage);
        assert_eq!(stale.circuit_revision, stale.doc_revision);

        // Direct `SnapshotPublisher` lifecycle (`is_stale`, `publish`, `reset`, `from_circuit`).
        let mut publisher = SnapshotPublisher::new();
        let mut circuit = Circuit::build(&doc, &symbols);
        assert!(publisher.is_stale(&circuit));
        assert!(publisher.latest().is_none());
        let pub1 = publisher.publish(&circuit);
        assert!(!publisher.is_stale(&circuit));
        assert!(publisher.last_stats().published);
        let pub1_again = publisher.publish(&circuit);
        assert!(pub1.ptr_eq(&pub1_again));
        assert!(!publisher.last_stats().published);

        let change = doc
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Value,
                text: Arc::from("2.2k"),
            })
            .unwrap();
        circuit.update(&doc, &symbols, &change);
        assert!(publisher.is_stale(&circuit));
        let pub2 = publisher.publish(&circuit);
        assert_eq!(pub2.revision(), doc.revision());
        assert!(pub1.check_fresh(&doc).is_err());
        assert!(pub2.check_fresh(&doc).is_ok());

        publisher.reset();
        assert!(publisher.latest().is_none());
        assert!(publisher.is_stale(&circuit));
        let standalone = CircuitSnapshot::from_circuit(&circuit);
        assert_snapshot_equals_circuit(&standalone, &circuit);
    }

    #[test]
    fn preview_derived_circuit_snapshot_rejects_live_doc_and_matches_fork() {
        let symbols = SymbolLibrary::builtin();
        let mut live = Doc::new();
        let r1 = place_resistor(&mut live, &symbols, pt(0, 0), "R1", "1k");
        let base_circuit = Circuit::build(&live, &symbols);

        // Fork `live`, apply `PREVIEW` on the fork via `update_preview`, and independently apply
        // `LIVE` on `live` at the exact same next revision.
        let mut fork = live.fork();
        let c_preview = fork
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Value,
                text: Arc::from("PREVIEW"),
            })
            .unwrap();
        let mut preview_circuit = base_circuit;
        assert!(preview_circuit.update_preview(&fork, &symbols, &c_preview));

        live.apply(Command::SetText {
            item: ItemId::Part(r1),
            field: TextField::Value,
            text: Arc::from("LIVE"),
        })
        .unwrap();
        assert_eq!(live.revision(), fork.revision());
        assert_ne!(live.lineage(), fork.lineage());

        // Every snapshot entry point must record the fork's actual lineage (rejecting `live` and
        // matching `fork` under CD18).
        let snap_from = CircuitSnapshot::from_circuit(&preview_circuit);
        assert_eq!(
            snap_from.part_value(snap_from.part_row(r1).unwrap()),
            "PREVIEW"
        );
        assert!(snap_from.check_fresh(&live).is_err());
        assert!(snap_from.check_fresh(&fork).is_ok());

        let mut pub_direct = SnapshotPublisher::new();
        let snap_pub = pub_direct.publish(&preview_circuit);
        assert!(snap_pub.check_fresh(&live).is_err());
        assert!(snap_pub.check_fresh(&fork).is_ok());

        let store_new = SnapshotStore::new(preview_circuit.clone());
        let snap_new = store_new.snapshot();
        assert!(snap_new.check_fresh(&live).is_err());
        assert!(snap_new.check_fresh(&fork).is_ok());

        let store_rep = SnapshotStore::build(&live, &symbols);
        let snap_live = store_rep.snapshot();
        assert!(snap_live.check_fresh(&live).is_ok());
        store_rep.replace(preview_circuit);
        let snap_rep = store_rep.snapshot();
        assert_eq!(
            snap_rep.part_value(snap_rep.part_row(r1).unwrap()),
            "PREVIEW"
        );
        assert!(snap_rep.check_fresh(&live).is_err());
        assert!(snap_rep.check_fresh(&fork).is_ok());
    }

    #[test]
    fn latest_never_blocks_while_slow_snapshot_waits_for_writer() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let r1 = place_resistor(&mut doc, &symbols, pt(0, 0), "R1", "1k");
        let store = SnapshotStore::build(&doc, &symbols);
        let reader = store.reader();

        // Publish initial snapshot into `latest`.
        let snap1 = reader.snapshot();
        assert_eq!(snap1.revision(), doc.revision());

        // Hold the writer lock (`live.write()`) and bump `live_gen` so a slow-path `snapshot()`
        // thread acquires `publisher` and blocks waiting for `live.read()`.
        let write_guard = store.state.live.write().expect("live write lock");
        store.state.live_gen.fetch_add(1, Ordering::Release);

        let slow_entered = Arc::new(Barrier::new(2));
        let slow_entered_c = Arc::clone(&slow_entered);
        let slow_reader = store.reader();
        let slow_handle = thread::spawn(move || {
            slow_entered_c.wait();
            slow_reader.snapshot()
        });
        slow_entered.wait();

        // Spin briefly until the slow thread holds `publisher` (so `try_lock` fails), proving
        // the slow thread is blocked inside `snapshot()` waiting on `write_guard`.
        for _ in 0..10_000 {
            if store.state.publisher.try_lock().is_err() {
                break;
            }
            thread::yield_now();
        }
        assert!(
            store.state.publisher.try_lock().is_err(),
            "expected slow-path reader to hold publisher mutex while waiting on writer"
        );

        // Probe `latest()` from a separate thread with a bounded receive so a regression that
        // makes `latest()` block on `publisher` fails cleanly after releasing `write_guard`
        // rather than deadlocking the test.
        let (tx, rx) = std::sync::mpsc::channel();
        let probe_reader = store.reader();
        let probe_handle = thread::spawn(move || {
            let _ = tx.send(probe_reader.latest());
        });
        let probe_result = rx.recv_timeout(std::time::Duration::from_secs(2));

        // Always release `write_guard` before asserting so all threads exit cleanly.
        drop(write_guard);
        let snap2 = slow_handle.join().expect("slow reader completes");
        probe_handle.join().expect("latest probe thread completes");

        let latest_while_blocked = probe_result
            .expect("latest() blocked behind writer / slow-path snapshot()")
            .expect("previously published snapshot");
        assert!(latest_while_blocked.ptr_eq(&snap1));
        assert_eq!(
            latest_while_blocked.part_value(latest_while_blocked.part_row(r1).unwrap()),
            "1k"
        );
        assert_eq!(snap2.revision(), doc.revision());
    }
}
