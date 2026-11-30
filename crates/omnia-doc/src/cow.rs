//! Internal copy-on-write containers for fast [`crate::Doc::fork`] (`AD3`, `AB2`).
//!
//! Both [`PagedVec`] and [`PtCowMap`] share unmodified chunks/shards across forks via `Arc` so
//! `Doc::fork()` is O(pages + shards) with zero per-item allocations, while single-owner edits
//! (`Arc::strong_count == 1`) mutate in place via `Arc::make_mut` with zero extra allocations.

use std::{
    ops::{Index, IndexMut},
    sync::Arc,
};

use rustc_hash::FxHashMap;

use crate::Pt;

const PAGE_SHIFT: usize = 8;
const PAGE_LEN: usize = 1 << PAGE_SHIFT;
const PAGE_MASK: usize = PAGE_LEN - 1;

/// Fixed-page copy-on-write vector (`PAGE_LEN = 256` slots per `Arc`-shared page).
#[derive(Debug)]
pub(crate) struct PagedVec<T> {
    pages: Vec<Arc<Vec<T>>>,
    len: usize,
}

impl<T> Default for PagedVec<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Clone for PagedVec<T> {
    fn clone(&self) -> Self {
        Self {
            pages: self.pages.clone(),
            len: self.len,
        }
    }
}

impl<T: PartialEq> PartialEq for PagedVec<T> {
    fn eq(&self, other: &Self) -> bool {
        if self.len != other.len || self.pages.len() != other.pages.len() {
            return false;
        }
        self.pages
            .iter()
            .zip(&other.pages)
            .all(|(a, b)| Arc::ptr_eq(a, b) || a == b)
    }
}

impl<T: Eq> Eq for PagedVec<T> {}

impl<T> PagedVec<T> {
    pub(crate) const fn new() -> Self {
        Self {
            pages: Vec::new(),
            len: 0,
        }
    }

    #[inline]
    pub(crate) const fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub(crate) fn get(&self, index: usize) -> Option<&T> {
        if index >= self.len {
            return None;
        }
        Some(&self.pages[index >> PAGE_SHIFT][index & PAGE_MASK])
    }

    pub(crate) fn clear(&mut self) {
        self.pages.clear();
        self.len = 0;
    }

    #[inline]
    pub(crate) fn iter(&self) -> impl DoubleEndedIterator<Item = &T> + ExactSizeIterator + '_ {
        (0..self.len).map(|index| &self.pages[index >> PAGE_SHIFT][index & PAGE_MASK])
    }
}

impl<T: Clone> PagedVec<T> {
    #[inline]
    pub(crate) fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        if index >= self.len {
            return None;
        }
        Some(&mut Arc::make_mut(&mut self.pages[index >> PAGE_SHIFT])[index & PAGE_MASK])
    }

    pub(crate) fn push(&mut self, value: T) {
        if self.len & PAGE_MASK == 0 {
            self.pages.push(Arc::new(vec![value]));
        } else {
            Arc::make_mut(self.pages.last_mut().expect("non-empty paged vec")).push(value);
        }
        self.len += 1;
    }

    pub(crate) fn resize_with(&mut self, new_len: usize, mut f: impl FnMut() -> T) {
        if new_len <= self.len {
            self.truncate(new_len);
            return;
        }
        let mut remaining = new_len - self.len;
        if self.len & PAGE_MASK != 0 {
            let room = PAGE_LEN - (self.len & PAGE_MASK);
            let take = remaining.min(room);
            let page = Arc::make_mut(self.pages.last_mut().expect("non-empty paged vec"));
            page.reserve(take);
            for _ in 0..take {
                page.push(f());
            }
            self.len += take;
            remaining -= take;
        }
        while remaining > 0 {
            let take = remaining.min(PAGE_LEN);
            let mut page = Vec::with_capacity(take);
            for _ in 0..take {
                page.push(f());
            }
            self.pages.push(Arc::new(page));
            self.len += take;
            remaining -= take;
        }
    }

    #[cfg(test)]
    pub(crate) fn resize(&mut self, new_len: usize, value: T) {
        self.resize_with(new_len, || value.clone());
    }

    pub(crate) fn truncate(&mut self, new_len: usize) {
        if new_len >= self.len {
            return;
        }
        let keep_pages = new_len.div_ceil(PAGE_LEN);
        self.pages.truncate(keep_pages);
        let tail = new_len & PAGE_MASK;
        if tail != 0 {
            Arc::make_mut(self.pages.last_mut().expect("tail page exists")).truncate(tail);
        }
        self.len = new_len;
    }

    pub(crate) fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> + '_ {
        self.pages
            .iter_mut()
            .flat_map(|page| Arc::make_mut(page).iter_mut())
    }
}

impl<T> Index<usize> for PagedVec<T> {
    type Output = T;

    #[inline]
    fn index(&self, index: usize) -> &T {
        self.get(index).expect("PagedVec index out of bounds")
    }
}

impl<T: Clone> IndexMut<usize> for PagedVec<T> {
    #[inline]
    fn index_mut(&mut self, index: usize) -> &mut T {
        self.get_mut(index).expect("PagedVec index out of bounds")
    }
}

impl<T: PartialEq> PagedVec<Option<T>> {
    /// Length up to the last `Some` entry (trailing `None` slots trimmed).
    pub(crate) fn trimmed_len(&self) -> usize {
        for (page_idx, page) in self.pages.iter().enumerate().rev() {
            if let Some(pos) = page.iter().rposition(Option::is_some) {
                return (page_idx << PAGE_SHIFT) + pos + 1;
            }
        }
        0
    }

    /// Equality ignoring trailing `None` slots, skipping pointer-equal full pages in O(1).
    pub(crate) fn eq_trimmed(&self, other: &Self) -> bool {
        let len = self.trimmed_len();
        if len != other.trimmed_len() {
            return false;
        }
        let full_pages = len >> PAGE_SHIFT;
        for page_idx in 0..full_pages {
            let a = &self.pages[page_idx];
            let b = &other.pages[page_idx];
            if !Arc::ptr_eq(a, b) && a != b {
                return false;
            }
        }
        let rem = len & PAGE_MASK;
        if rem != 0 {
            let a = &self.pages[full_pages];
            let b = &other.pages[full_pages];
            if !Arc::ptr_eq(a, b) && a[..rem] != b[..rem] {
                return false;
            }
        }
        true
    }
}

const PT_SHARDS: usize = 256;

/// Maps `at` into a `16×16` spatial tile shard so nearby edits touch only a handful of shards.
#[inline]
fn pt_shard(at: Pt) -> usize {
    let tx = (crate::index::cell_of(at.x) >> 1) & 15;
    let ty = (crate::index::cell_of(at.y) >> 1) & 15;
    (ty << 4) | tx
}

/// Spatially sharded copy-on-write map keyed by [`Pt`].
///
/// Empty maps allocate nothing; non-empty maps hold at most 256 `Arc`-shared `FxHashMap` shards
/// so `Doc::fork()` clones only the shard pointer table and local edits copy-on-write only the
/// shards they touch.
#[derive(Debug)]
pub(crate) struct PtCowMap<V> {
    shards: Vec<Option<Arc<FxHashMap<Pt, V>>>>,
    len: usize,
}

impl<V> Default for PtCowMap<V> {
    fn default() -> Self {
        Self {
            shards: Vec::new(),
            len: 0,
        }
    }
}

impl<V> Clone for PtCowMap<V> {
    fn clone(&self) -> Self {
        Self {
            shards: self.shards.clone(),
            len: self.len,
        }
    }
}

impl<V> PtCowMap<V> {
    #[cfg(test)]
    #[inline]
    pub(crate) const fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn clear(&mut self) {
        self.shards.clear();
        self.len = 0;
    }

    #[inline]
    pub(crate) fn get(&self, at: &Pt) -> Option<&V> {
        if self.shards.is_empty() {
            return None;
        }
        self.shards[pt_shard(*at)].as_ref()?.get(at)
    }

    #[inline]
    pub(crate) fn contains_key(&self, at: &Pt) -> bool {
        self.get(at).is_some()
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &Pt> + '_ {
        self.shards.iter().flatten().flat_map(|m| m.keys())
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&Pt, &V)> + '_ {
        self.shards.iter().flatten().flat_map(|m| m.iter())
    }
}

impl<V: Clone> PtCowMap<V> {
    #[inline]
    pub(crate) fn get_mut(&mut self, at: &Pt) -> Option<&mut V> {
        if self.shards.is_empty() {
            return None;
        }
        let shard = self.shards[pt_shard(*at)].as_mut()?;
        if !shard.contains_key(at) {
            return None;
        }
        Arc::make_mut(shard).get_mut(at)
    }

    pub(crate) fn insert(&mut self, at: Pt, value: V) -> Option<V> {
        if self.shards.is_empty() {
            self.shards = vec![None; PT_SHARDS];
        }
        let shard = self.shards[pt_shard(at)].get_or_insert_with(|| Arc::new(FxHashMap::default()));
        let old = Arc::make_mut(shard).insert(at, value);
        if old.is_none() {
            self.len += 1;
        }
        old
    }

    pub(crate) fn remove(&mut self, at: &Pt) -> Option<V> {
        if self.shards.is_empty() {
            return None;
        }
        let shard = self.shards[pt_shard(*at)].as_mut()?;
        if !shard.contains_key(at) {
            return None;
        }
        let old = Arc::make_mut(shard).remove(at);
        if old.is_some() {
            self.len -= 1;
        }
        old
    }
}

impl<V: Clone + Default> PtCowMap<V> {
    pub(crate) fn entry_or_default(&mut self, at: Pt) -> &mut V {
        if self.shards.is_empty() {
            self.shards = vec![None; PT_SHARDS];
        }
        let shard = self.shards[pt_shard(at)].get_or_insert_with(|| Arc::new(FxHashMap::default()));
        let map = Arc::make_mut(shard);
        match map.entry(at) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                self.len += 1;
                entry.insert(V::default())
            }
        }
    }
}

impl<V> Index<&Pt> for PtCowMap<V> {
    type Output = V;

    #[inline]
    fn index(&self, at: &Pt) -> &V {
        self.get(at).expect("PtCowMap key missing")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paged_vec_cow_isolation_and_truncation() {
        let mut a = PagedVec::new();
        for i in 0..600u32 {
            a.push(Some(i));
        }
        let mut b = a.clone();
        assert_eq!(a, b);
        assert!(Arc::ptr_eq(&a.pages[0], &b.pages[0]));
        assert!(Arc::ptr_eq(&a.pages[2], &b.pages[2]));

        // Mutating page 1 leaves page 0 and page 2 shared.
        b[300] = Some(9999);
        assert!(Arc::ptr_eq(&a.pages[0], &b.pages[0]));
        assert!(!Arc::ptr_eq(&a.pages[1], &b.pages[1]));
        assert!(Arc::ptr_eq(&a.pages[2], &b.pages[2]));
        assert_eq!(a[300], Some(300));
        assert_eq!(b[300], Some(9999));

        // Trimmed equality ignores trailing None slots across page boundaries.
        let mut c = a.clone();
        c.resize_with(900, || None);
        assert!(a.eq_trimmed(&c));
        c.truncate(600);
        assert_eq!(a, c);
    }

    #[test]
    fn pt_cow_map_isolation_and_miss_does_not_clone() {
        let mut a = PtCowMap::default();
        let p0 = Pt { x: 0, y: 0 };
        let p1 = Pt {
            x: 200_000_000,
            y: 200_000_000,
        };
        let missing = Pt { x: 1, y: 0 };
        a.insert(p0, 1u32);
        a.insert(p1, 2u32);

        let mut b = a.clone();
        assert_eq!(b.get_mut(&missing), None);
        assert_eq!(b.remove(&missing), None);
        // Misses did not trigger CoW on p0's shard.
        assert!(Arc::ptr_eq(
            a.shards[pt_shard(p0)].as_ref().unwrap(),
            b.shards[pt_shard(p0)].as_ref().unwrap(),
        ));

        *b.get_mut(&p0).unwrap() = 10;
        assert_eq!(a.get(&p0), Some(&1));
        assert_eq!(b.get(&p0), Some(&10));
        assert!(Arc::ptr_eq(
            a.shards[pt_shard(p1)].as_ref().unwrap(),
            b.shards[pt_shard(p1)].as_ref().unwrap(),
        ));
    }
}
