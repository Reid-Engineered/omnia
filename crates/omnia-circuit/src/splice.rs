//! Batched in-place edit of a sorted column (`CB1`, `CB9`).
//!
//! The findings list, the CD18 net order and the outline part order are sorted vectors read as
//! slices. An edit removes and inserts a few entries. [`Splice`] applies them in one pass in which
//! only the elements between an unbalanced removal and insertion move, each at most once, so a
//! replacement at an unchanged position moves nothing. Its buffers are reused, so a warm splice
//! allocates nothing.

use std::ops::Range;

/// Pending removals and insertions against a sorted column of `u32::MAX` or fewer elements.
///
/// Use: [`Splice::clear`], [`Splice::remove`] for each doomed index, [`Splice::seal_removals`],
/// then [`Splice::lower_bound`] for each new element, [`Splice::insert`] for their positions with
/// the new elements sorted by position and then order, [`Splice::apply`], and finally
/// [`Splice::inserted_slots`] to drop the new elements in. Only new elements that share a
/// position are ever compared with each other.
#[derive(Debug, Clone, Default)]
pub(crate) struct Splice {
    removals: Vec<u32>,
    /// Maximal runs of adjacent removals, ascending.
    runs: Vec<(u32, u32)>,
    /// Old-coordinate insert positions, ascending.
    inserts: Vec<u32>,
    /// New index of each insertion.
    slots: Vec<u32>,
    /// Surviving segments `(start, end, shift)` in old coordinates. A column may hold up to
    /// `u32::MAX` elements, so a shift in either direction needs more than 32 bits.
    segments: Vec<(u32, u32, i64)>,
}

impl Splice {
    pub(crate) fn clear(&mut self) {
        self.removals.clear();
        self.runs.clear();
        self.inserts.clear();
        self.slots.clear();
        self.segments.clear();
    }

    /// Marks old index `at` for removal. Each index is marked at most once.
    #[inline]
    pub(crate) fn remove(&mut self, at: usize) {
        self.removals
            .push(u32::try_from(at).expect("splice index overflow"));
    }

    #[inline]
    pub(crate) fn has_removals(&self) -> bool {
        !self.removals.is_empty()
    }

    /// Sorts the removals; required before any search or [`Splice::apply`].
    pub(crate) fn seal_removals(&mut self) {
        self.removals.sort_unstable();
        self.runs.clear();
        for &at in &self.removals {
            match self.runs.last_mut() {
                Some(run) if run.1 == at => run.1 = at + 1,
                _ => self.runs.push((at, at + 1)),
            }
        }
    }

    /// Removal indices in ascending order (after [`Splice::seal_removals`]).
    #[inline]
    pub(crate) fn removals(&self) -> &[u32] {
        &self.removals
    }

    /// The removal run containing `at`, if `at` is being removed.
    #[inline]
    fn run_of(&self, at: usize) -> Option<(usize, usize)> {
        let at = at as u32;
        let idx = self.runs.partition_point(|&(_, end)| end <= at);
        match self.runs.get(idx) {
            Some(&(start, end)) if start <= at => Some((start as usize, end as usize)),
            _ => None,
        }
    }

    /// First surviving index in `at..hi`, or `hi`.
    #[inline]
    fn next_live(&self, at: usize, hi: usize) -> usize {
        self.run_of(at).map_or(at, |(_, end)| end.min(hi))
    }

    /// Last surviving index before `at`.
    #[inline]
    fn prev_live(&self, at: usize) -> Option<usize> {
        let candidate = at.checked_sub(1)?;
        match self.run_of(candidate) {
            Some((start, _)) => start.checked_sub(1),
            None => Some(candidate),
        }
    }

    /// Old-coordinate position in `0..=len` before which a new element belongs, comparing only
    /// surviving elements. `is_less(i)` says whether old element `i` sorts before the new one.
    ///
    /// Every place between two survivors is named by one position (the first), so positions never
    /// decrease as the new elements increase. `hint` is tried first and costs two comparisons when
    /// it is right.
    pub(crate) fn lower_bound(
        &self,
        len: usize,
        hint: Option<usize>,
        mut is_less: impl FnMut(usize) -> bool,
    ) -> usize {
        if let Some(at) = hint
            && at <= len
        {
            let after = self.next_live(at, len);
            if (after == len || !is_less(after)) && self.prev_live(at).is_none_or(&mut is_less) {
                return self.canonical(at);
            }
        }
        let (mut lo, mut hi) = (0, len);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let probe = self.next_live(mid, hi);
            if probe == hi {
                hi = mid;
            } else if is_less(probe) {
                lo = probe + 1;
            } else {
                hi = mid;
            }
        }
        self.canonical(lo)
    }

    /// The first of the positions equivalent to `at`.
    #[inline]
    fn canonical(&self, at: usize) -> usize {
        at.checked_sub(1)
            .and_then(|before| self.run_of(before))
            .map_or(at, |(start, _)| start)
    }

    /// Whether inserting at `position` refills the place vacated by the removal of old index
    /// `removed`.
    #[inline]
    pub(crate) fn refills(&self, position: usize, removed: usize) -> bool {
        self.run_of(removed)
            .is_some_and(|(start, _)| start == position)
    }

    /// Records an insertion before old index `at`; calls must be in ascending element order.
    #[inline]
    pub(crate) fn insert(&mut self, at: usize) {
        debug_assert!(self.inserts.last().is_none_or(|&p| p as usize <= at));
        self.inserts
            .push(u32::try_from(at).expect("splice index overflow"));
    }

    /// Length of the column after applying the edit to `len` elements.
    #[inline]
    pub(crate) fn new_len(&self, len: usize) -> usize {
        len + self.inserts.len() - self.removals.len()
    }

    /// Moves every surviving element to its new index. Each call to `rotate(range, left, k)`
    /// rotates that range of the column by `k` places, leftwards if `left`; apply it to every
    /// column kept in step. The column must already be at least `max(len, new_len)` long. Removed
    /// elements end up in insertion slots or beyond `new_len`.
    pub(crate) fn apply(&mut self, len: usize, mut rotate: impl FnMut(Range<usize>, bool, usize)) {
        self.slots.clear();
        self.segments.clear();
        let (mut start, mut shift) = (0u32, 0i64);
        let (mut r, mut i) = (0usize, 0usize);
        loop {
            let next_removal = self.removals.get(r).copied();
            let next_insert = self.inserts.get(i).copied();
            match (next_removal, next_insert) {
                (removal, Some(at)) if removal.is_none_or(|rm| at <= rm) => {
                    self.segments.push((start, at, shift));
                    self.slots.push(displaced(at, shift));
                    shift += 1;
                    i += 1;
                    start = at;
                }
                (Some(at), _) => {
                    self.segments.push((start, at, shift));
                    shift -= 1;
                    r += 1;
                    start = at + 1;
                }
                _ => break,
            }
        }
        self.segments
            .push((start, u32::try_from(len).expect("splice overflow"), shift));

        // Left-moving segments front to back, then right-moving segments back to front: no move
        // then overwrites an element that has not moved yet. A rotation is a bulk move that only
        // reshuffles the vacated places.
        for &(s, e, d) in &self.segments {
            if d < 0 && e > s {
                let k = usize::try_from(d.unsigned_abs()).expect("splice shift overflow");
                rotate(s as usize - k..e as usize, true, k);
            }
        }
        for &(s, e, d) in self.segments.iter().rev() {
            if d > 0 && e > s {
                let k = usize::try_from(d.unsigned_abs()).expect("splice shift overflow");
                rotate(s as usize..e as usize + k, false, k);
            }
        }
    }

    /// New index of each insertion, in insertion order (after [`Splice::apply`]).
    #[inline]
    pub(crate) fn inserted_slots(&self) -> &[u32] {
        &self.slots
    }

    /// New-coordinate ranges holding elements that moved (after [`Splice::apply`]).
    pub(crate) fn moved_ranges(&self) -> impl Iterator<Item = Range<usize>> {
        self.segments
            .iter()
            .filter(|&&(s, e, d)| d != 0 && e > s)
            .map(|&(s, e, d)| displaced(s, d) as usize..displaced(e, d) as usize)
    }
}

/// The new index of old position `at` after a displacement of `shift`.
#[inline]
fn displaced(at: u32, shift: i64) -> u32 {
    u32::try_from(i64::from(at) + shift).expect("splice position within the column")
}

/// Applies one [`Splice::apply`] rotation to a column.
#[inline]
pub(crate) fn rotate_column<T>(column: &mut [T], range: Range<usize>, left: bool, k: usize) {
    let part = &mut column[range];
    if left {
        part.rotate_left(k);
    } else {
        part.rotate_right(k);
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// The whole `u32` index range displaces both ways, including by more than `i32` holds.
    #[test]
    fn displacement_covers_the_documented_index_range() {
        let beyond_i32 = i64::from(i32::MAX) + 5;
        assert_eq!(
            displaced(u32::MAX - 1, -beyond_i32),
            u32::MAX - 1 - (1 << 31) - 4
        );
        assert_eq!(displaced(7, beyond_i32), (1 << 31) + 11);
        assert_eq!(displaced(u32::MAX, -i64::from(u32::MAX)), 0);
        assert_eq!(displaced(0, i64::from(u32::MAX)), u32::MAX);
    }

    proptest! {
        /// A splice equals removing then merging into a freshly sorted vector, with any hint.
        #[test]
        fn splice_matches_sort_oracle(
            old in prop::collection::btree_set(0u32..400, 0..80),
            doomed in prop::collection::vec(any::<prop::sample::Index>(), 0..40),
            added in prop::collection::btree_set(400u32..800, 0..40),
            hints in prop::collection::vec(0usize..100, 40),
        ) {
            // Interleave new keys with old ones: old keys are even, new keys are odd.
            let mut column: Vec<u32> = old.iter().map(|k| k * 2).collect();
            let added: std::collections::BTreeSet<u32> =
                added.iter().map(|k| (k - 400) * 2 + 1).collect();
            let len = column.len();
            let doomed: std::collections::BTreeSet<usize> = if len == 0 {
                Default::default()
            } else {
                doomed.iter().map(|i| i.index(len)).collect()
            };

            let mut expected: Vec<u32> = column
                .iter()
                .enumerate()
                .filter(|(i, _)| !doomed.contains(i))
                .map(|(_, &k)| k)
                .chain(added.iter().copied())
                .collect();
            expected.sort_unstable();

            let mut splice = Splice::default();
            for &at in doomed.iter().rev() {
                splice.remove(at);
            }
            splice.seal_removals();
            for (n, &key) in added.iter().enumerate() {
                let at = splice.lower_bound(len, Some(hints[n % hints.len()]), |i| {
                    assert!(!doomed.contains(&i), "removed elements are never compared");
                    column[i] < key
                });
                splice.insert(at);
            }
            let new_len = splice.new_len(len);
            column.resize(len.max(new_len), u32::MAX);
            splice.apply(len, |range, left, k| rotate_column(&mut column, range, left, k));
            for (&slot, &key) in splice.inserted_slots().iter().zip(added.iter()) {
                column[slot as usize] = key;
            }
            column.truncate(new_len);
            prop_assert_eq!(column, expected);
        }
    }
}
