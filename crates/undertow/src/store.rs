//! Compact indexed storage for operator state.
//!
//! `Index` maps a key to a multiset of rows. Keys and rows live in byte arenas and are addressed by u32 ids, so a row
//! costs its encoded bytes plus about 60 bytes of bookkeeping and no heap allocation of its own. Freed space is reused
//! through size classes instead of compaction, which would stall a single update.

use std::borrow::Borrow;
use std::collections::BTreeMap;

const NONE: u32 = u32::MAX;

pub fn hash(bytes: &[u8]) -> u32 {
    const K: u64 = 0x9E37_79B9_7F4A_7C15;
    #[inline]
    fn mix(h: u64, v: u64) -> u64 {
        let m = u128::from(h ^ v) * u128::from(K);
        (m as u64) ^ (m >> 64) as u64
    }
    let mut h = K ^ bytes.len() as u64;
    let (chunks, rest) = bytes.as_chunks::<8>();
    for chunk in chunks {
        h = mix(h, u64::from_le_bytes(*chunk));
    }
    let mut tail = [0u8; 8];
    tail[..rest.len()].copy_from_slice(rest);
    h = mix(h, u64::from_le_bytes(tail));
    (mix(h, K) >> 32) as u32
}

/// Growable array in pages that never move, so that growing cannot stall an update by copying megabytes. Only the first
/// page grows like a `Vec`, which keeps small operators small.
struct Paged<T> {
    pages: Vec<Vec<T>>,
}

impl<T> Default for Paged<T> {
    fn default() -> Self {
        Paged { pages: Vec::new() }
    }
}

impl<T: Copy> Paged<T> {
    const BITS: u32 = 13;
    const PAGE: usize = 1 << Self::BITS;

    fn len(&self) -> usize {
        self.pages.last().map_or(0, |last| (self.pages.len() - 1) * Self::PAGE + last.len())
    }

    fn push(&mut self, value: T) {
        match self.pages.last_mut() {
            Some(last) if last.len() < Self::PAGE => last.push(value),
            Some(_) => {
                let mut page = Vec::with_capacity(Self::PAGE);
                page.push(value);
                self.pages.push(page);
            }
            None => self.pages.push(vec![value]),
        }
    }

    #[inline]
    fn get(&self, i: usize) -> Option<&T> {
        self.pages.get(i >> Self::BITS)?.get(i & (Self::PAGE - 1))
    }

    /// Overwrites a slot, or appends if `i` is the next free one.
    fn put(&mut self, i: usize, value: T) {
        if i == self.len() {
            self.push(value);
        } else {
            self[i] = value;
        }
    }

    fn iter(&self) -> impl Iterator<Item = &T> {
        self.pages.iter().flatten()
    }

    fn clear(&mut self) {
        self.pages.clear();
    }

    fn bytes(&self) -> usize {
        self.pages.iter().map(|p| p.capacity() * size_of::<T>()).sum()
    }
}

impl<T: Copy> std::ops::Index<usize> for Paged<T> {
    type Output = T;
    #[inline]
    fn index(&self, i: usize) -> &T {
        &self.pages[i >> Self::BITS][i & (Self::PAGE - 1)]
    }
}

impl<T: Copy> std::ops::IndexMut<usize> for Paged<T> {
    #[inline]
    fn index_mut(&mut self, i: usize) -> &mut T {
        &mut self.pages[i >> Self::BITS][i & (Self::PAGE - 1)]
    }
}

/// One open addressing table with linear probing and backward-shift deletion.
#[derive(Default)]
struct Slots {
    /// `hash << 32 | id + 1`; 0 is empty.
    slots: Vec<u64>,
    len: usize,
}

impl Slots {
    fn mask(&self) -> usize {
        self.slots.len() - 1
    }

    #[inline]
    fn find(&self, hash: u32, eq: impl Fn(u32) -> bool) -> Option<u32> {
        if self.len == 0 {
            return None;
        }
        let mut i = hash as usize & self.mask();
        loop {
            let slot = self.slots[i];
            if slot == 0 {
                return None;
            }
            let id = (slot as u32) - 1;
            if (slot >> 32) as u32 == hash && eq(id) {
                return Some(id);
            }
            i = (i + 1) & self.mask();
        }
    }

    fn place(&mut self, slot: u64) {
        let mut i = (slot >> 32) as usize & self.mask();
        while self.slots[i] != 0 {
            i = (i + 1) & self.mask();
        }
        self.slots[i] = slot;
        self.len += 1;
    }

    /// Returns whether the entry was here.
    fn remove(&mut self, wanted: u64) -> bool {
        if self.len == 0 {
            return false;
        }
        let mask = self.mask();
        let mut hole = (wanted >> 32) as usize & mask;
        while self.slots[hole] != wanted {
            if self.slots[hole] == 0 {
                return false;
            }
            hole = (hole + 1) & mask;
        }
        let mut i = hole;
        loop {
            i = (i + 1) & mask;
            let slot = self.slots[i];
            if slot == 0 {
                break;
            }
            // Move the entry back if its home position does not lie between the hole and it.
            let home = (slot >> 32) as usize & mask;
            if (i.wrapping_sub(home) & mask) >= (i.wrapping_sub(hole) & mask) {
                self.slots[hole] = slot;
                hole = i;
            }
        }
        self.slots[hole] = 0;
        self.len -= 1;
        true
    }
}

/// Hash table of (hash, id) pairs. The caller owns the keys and supplies the equality test.
///
/// Growing is spread over the following inserts: entries move from `old` to `new` in whole clusters, so probing in
/// `old` stays correct and no single update pays for a table with millions of entries.
#[derive(Default)]
pub struct HashIndex {
    new: Slots,
    old: Slots,
    /// Next position of `old` to move; the slot before it is always empty.
    cursor: usize,
}

impl HashIndex {
    /// Slots visited per insert while growing; 2 would be enough to finish before the new table is full.
    const STRIDE: usize = 16;
    /// Tables up to this size move at once.
    const SMALL: usize = 1024;

    #[inline]
    pub fn find(&self, hash: u32, eq: impl Fn(u32) -> bool) -> Option<u32> {
        self.new.find(hash, &eq).or_else(|| self.old.find(hash, eq))
    }

    /// The caller guarantees that the key is not present.
    pub fn insert(&mut self, hash: u32, id: u32) {
        if self.old.len > 0 {
            self.migrate(Self::STRIDE);
        }
        if (self.len() + 1) * 5 > self.new.slots.len() * 4 {
            self.migrate(usize::MAX);
            let grown = Slots { slots: vec![0; (self.new.slots.len() * 2).max(8)], len: 0 };
            self.old = std::mem::replace(&mut self.new, grown);
            // Start behind an empty slot; the table is at most 80 % full, so there is one.
            self.cursor = self.old.slots.iter().position(|s| *s == 0).map_or(0, |i| i + 1);
            if self.old.slots.len() <= Self::SMALL {
                self.migrate(usize::MAX);
            }
        }
        self.new.place(u64::from(hash) << 32 | u64::from(id + 1));
    }

    /// Moves at least `stride` slots, and always up to the end of a cluster.
    fn migrate(&mut self, stride: usize) {
        let mut seen = 0;
        while self.old.len > 0 {
            let i = self.cursor & self.old.mask();
            let slot = std::mem::take(&mut self.old.slots[i]);
            self.cursor += 1;
            seen += 1;
            if slot != 0 {
                self.old.len -= 1;
                self.new.place(slot);
            } else if seen >= stride {
                return;
            }
        }
        self.old = Slots::default();
    }

    pub fn remove(&mut self, hash: u32, id: u32) {
        let wanted = u64::from(hash) << 32 | u64::from(id + 1);
        let found = self.new.remove(wanted) || self.old.remove(wanted);
        debug_assert!(found, "removing an id that is not in the table");
    }

    fn len(&self) -> usize {
        self.new.len + self.old.len
    }

    fn clear(&mut self) {
        *self = HashIndex::default();
    }

    pub fn bytes(&self) -> usize {
        (self.new.slots.capacity() + self.old.slots.capacity()) * 8
    }
}

/// Position in an arena: 40 bits offset, 24 bits length.
#[derive(Clone, Copy, Default)]
struct Loc(u64);

/// Longest encoded row the arena can address.
pub const MAX_ROW: usize = (1 << 24) - 1;

/// Bytes in pages that never move. An offset is `page << BITS | position`; a row that is longer than a page gets one of
/// its own.
#[derive(Default)]
struct Arena {
    pages: Vec<Vec<u8>>,
    /// Free blocks by size class, see `class_of`.
    free: Vec<Vec<u64>>,
}

impl Arena {
    /// Classes below this one are multiples of 4 bytes, the ones above are powers of two.
    const FINE: usize = 1024;
    const BITS: u32 = 18;
    const PAGE: usize = 1 << Self::BITS;

    /// Size class of a block and the bytes it takes.
    fn class_of(len: usize) -> (usize, usize) {
        let words = len.div_ceil(4);
        if words < Self::FINE {
            return (words, words * 4);
        }
        let size = len.next_power_of_two();
        (Self::FINE + size.trailing_zeros() as usize, size)
    }

    fn alloc(&mut self, bytes: &[u8]) -> Loc {
        assert!(bytes.len() <= MAX_ROW, "row length is checked when rows are built");
        if bytes.is_empty() {
            return Loc(0);
        }
        let (class, need) = Self::class_of(bytes.len());
        let len = (bytes.len() as u64) << 40;
        if let Some(offset) = self.free.get_mut(class).and_then(Vec::pop) {
            let at = offset as usize & (Self::PAGE - 1);
            self.pages[offset as usize >> Self::BITS][at..at + bytes.len()].copy_from_slice(bytes);
            return Loc(len | offset);
        }
        if self.pages.last().is_none_or(|p| p.len() + need > Self::PAGE) {
            // The first page starts small, for the many operators that keep only a few rows.
            self.pages.push(if self.pages.is_empty() { Vec::new() } else { Vec::with_capacity(need.max(Self::PAGE)) });
        }
        let page = self.pages.len() - 1;
        let data = &mut self.pages[page];
        let at = data.len();
        data.extend_from_slice(bytes);
        data.resize(at + need, 0);
        Loc(len | ((page as u64) << Self::BITS | at as u64))
    }

    #[inline]
    fn get(&self, loc: Loc) -> &[u8] {
        let (offset, len) = ((loc.0 & ((1 << 40) - 1)) as usize, (loc.0 >> 40) as usize);
        if len == 0 {
            return &[];
        }
        let at = offset & (Self::PAGE - 1);
        &self.pages[offset >> Self::BITS][at..at + len]
    }

    fn release(&mut self, loc: Loc) {
        let (class, _) = Self::class_of((loc.0 >> 40) as usize);
        if class == 0 {
            return;
        }
        if self.free.len() <= class {
            self.free.resize_with(class + 1, Vec::new);
        }
        self.free[class].push(loc.0 & ((1 << 40) - 1));
    }

    fn clear(&mut self) {
        self.pages.clear();
        self.free.clear();
    }

    fn bytes(&self) -> usize {
        self.pages.iter().map(Vec::capacity).sum::<usize>() + self.free.iter().map(|f| f.capacity() * 8).sum::<usize>()
    }
}

/// Interns byte strings as small ids. Ids are reused after removal.
#[derive(Default)]
pub struct KeyMap {
    arena: Arena,
    locs: Paged<Loc>,
    live: Paged<bool>,
    free: Vec<u32>,
    table: HashIndex,
}

impl KeyMap {
    #[inline]
    pub fn find(&self, key: &[u8]) -> Option<u32> {
        self.table.find(hash(key), |id| self.key(id) == key)
    }

    /// Returns the id and whether it is new.
    pub fn insert(&mut self, key: &[u8]) -> (u32, bool) {
        let h = hash(key);
        if let Some(id) = self.table.find(h, |id| self.key(id) == key) {
            return (id, false);
        }
        let loc = self.arena.alloc(key);
        let id = if let Some(id) = self.free.pop() {
            self.locs[id as usize] = loc;
            self.live[id as usize] = true;
            id
        } else {
            self.locs.push(loc);
            self.live.push(true);
            (self.locs.len() - 1) as u32
        };
        self.table.insert(h, id);
        (id, true)
    }

    pub fn remove(&mut self, id: u32) {
        let loc = self.locs[id as usize];
        self.table.remove(hash(self.arena.get(loc)), id);
        self.arena.release(loc);
        self.live[id as usize] = false;
        self.free.push(id);
    }

    #[inline]
    pub fn key(&self, id: u32) -> &[u8] {
        self.arena.get(self.locs[id as usize])
    }

    pub fn ids(&self) -> impl Iterator<Item = u32> + '_ {
        (0..self.locs.len() as u32).filter(|id| self.live[*id as usize])
    }

    pub fn len(&self) -> usize {
        self.table.len()
    }

    pub fn is_empty(&self) -> bool {
        self.table.len() == 0
    }

    pub fn clear(&mut self) {
        self.arena.clear();
        self.locs.clear();
        self.live.clear();
        self.free.clear();
        self.table.clear();
    }

    pub fn bytes(&self) -> usize {
        self.arena.bytes() + self.locs.bytes() + self.live.bytes() + self.free.capacity() * 4 + self.table.bytes()
    }
}

/// Byte string to weight; entries with weight zero disappear.
#[derive(Default)]
pub struct Weights {
    pub keys: KeyMap,
    weights: Paged<i64>,
}

impl Weights {
    pub fn get(&self, key: &[u8]) -> i64 {
        self.keys.find(key).map_or(0, |id| self.weights[id as usize])
    }

    pub fn add(&mut self, key: &[u8], w: i64) {
        self.set(key, self.get(key) + w);
    }

    pub fn set(&mut self, key: &[u8], w: i64) {
        if w == 0 {
            if let Some(id) = self.keys.find(key) {
                self.keys.remove(id);
            }
            return;
        }
        let (id, _) = self.keys.insert(key);
        self.weights.put(id as usize, w);
    }

    pub fn iter(&self) -> impl Iterator<Item = (&[u8], i64)> {
        self.keys.ids().map(|id| (self.keys.key(id), self.weights[id as usize]))
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn clear(&mut self) {
        self.keys.clear();
        self.weights.clear();
    }

    pub fn bytes(&self) -> usize {
        self.keys.bytes() + self.weights.bytes()
    }
}

#[derive(Clone, Copy)]
struct Head {
    first: u32,
    rows: u32,
    weight: i64,
    /// Rows of this key are also in `row_table`.
    hashed: bool,
}

#[derive(Clone, Copy)]
struct Slot {
    loc: Loc,
    weight: i64,
    key: u32,
    next: u32,
    prev: u32,
}

/// Key to multiset of rows, with O(1) weight updates even for keys with millions of rows.
#[derive(Default)]
pub struct Index {
    keys: KeyMap,
    heads: Paged<Head>,
    arena: Arena,
    slots: Paged<Slot>,
    free: Vec<u32>,
    /// Finds a row by (key id, bytes). Only filled for keys with more than `SCAN_LIMIT` rows.
    row_table: HashIndex,
    len: usize,
}

/// Up to this many rows a key's list is scanned; most keys never pay for a second hash entry.
const SCAN_LIMIT: u32 = 12;

fn row_hash(key: u32, row: &[u8]) -> u32 {
    hash(row) ^ key.wrapping_mul(0x9E37_79B1).rotate_left(15)
}

impl Index {
    pub fn update(&mut self, key: &[u8], row: &[u8], w: i64) {
        if w == 0 {
            return;
        }
        let (k, new) = self.keys.insert(key);
        if new {
            let head = Head { first: NONE, rows: 0, weight: 0, hashed: false };
            self.heads.put(k as usize, head);
        }
        self.heads[k as usize].weight += w;
        match self.find_row(k, row) {
            Some(slot) => {
                self.slots[slot as usize].weight += w;
                if self.slots[slot as usize].weight == 0 {
                    self.unlink(slot);
                }
            }
            None => self.link(k, row, w),
        }
    }

    fn find_row(&self, k: u32, row: &[u8]) -> Option<u32> {
        let head = &self.heads[k as usize];
        if head.hashed {
            return self.row_table.find(row_hash(k, row), |s| {
                let slot = &self.slots[s as usize];
                slot.key == k && self.arena.get(slot.loc) == row
            });
        }
        let mut s = head.first;
        while s != NONE {
            let slot = &self.slots[s as usize];
            if self.arena.get(slot.loc) == row {
                return Some(s);
            }
            s = slot.next;
        }
        None
    }

    fn link(&mut self, k: u32, row: &[u8], w: i64) {
        let head = self.heads[k as usize];
        let slot = Slot { loc: self.arena.alloc(row), weight: w, key: k, next: head.first, prev: NONE };
        let s = if let Some(s) = self.free.pop() {
            self.slots[s as usize] = slot;
            s
        } else {
            self.slots.push(slot);
            (self.slots.len() - 1) as u32
        };
        if head.first != NONE {
            self.slots[head.first as usize].prev = s;
        }
        let head = &mut self.heads[k as usize];
        head.first = s;
        head.rows += 1;
        self.len += 1;
        if head.hashed {
            self.row_table.insert(row_hash(k, row), s);
        } else if head.rows > SCAN_LIMIT {
            head.hashed = true;
            let mut s = head.first;
            while s != NONE {
                let slot = self.slots[s as usize];
                self.row_table.insert(row_hash(k, self.arena.get(slot.loc)), s);
                s = slot.next;
            }
        }
    }

    fn unlink(&mut self, s: u32) {
        let slot = self.slots[s as usize];
        let head = &mut self.heads[slot.key as usize];
        if slot.prev == NONE {
            head.first = slot.next;
        } else {
            self.slots[slot.prev as usize].next = slot.next;
        }
        if slot.next != NONE {
            self.slots[slot.next as usize].prev = slot.prev;
        }
        if head.hashed {
            self.row_table.remove(row_hash(slot.key, self.arena.get(slot.loc)), s);
        }
        head.rows -= 1;
        let empty = head.rows == 0;
        self.arena.release(slot.loc);
        // `key` doubles as the liveness marker for whole-index scans.
        self.slots[s as usize].key = NONE;
        self.free.push(s);
        self.len -= 1;
        if empty {
            self.keys.remove(slot.key);
        }
    }

    #[inline]
    pub fn find(&self, key: &[u8]) -> Option<u32> {
        self.keys.find(key)
    }

    pub fn key(&self, k: u32) -> &[u8] {
        self.keys.key(k)
    }

    pub fn key_ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.keys.ids()
    }

    /// Sum of the weights below a key.
    pub fn weight(&self, k: u32) -> i64 {
        self.heads[k as usize].weight
    }

    pub fn row_count(&self, k: u32) -> usize {
        self.heads[k as usize].rows as usize
    }

    /// Weight of one row, 0 if absent.
    pub fn row_weight(&self, k: u32, row: &[u8]) -> i64 {
        self.find_row(k, row).map_or(0, |s| self.slots[s as usize].weight)
    }

    pub fn rows(&self, k: u32) -> impl Iterator<Item = (&[u8], i64)> {
        let mut s = self.heads[k as usize].first;
        std::iter::from_fn(move || {
            let slot = self.slots.get(s as usize)?;
            s = slot.next;
            Some((self.arena.get(slot.loc), slot.weight))
        })
    }

    /// All rows as (key, row, weight), in slot order: oldest first until space is reused.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8], &[u8], i64)> {
        let live = self.slots.iter().filter(|s| s.key != NONE);
        live.map(|s| (self.keys.key(s.key), self.arena.get(s.loc), s.weight))
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.keys.clear();
        self.heads.clear();
        self.arena.clear();
        self.slots.clear();
        self.free.clear();
        self.row_table.clear();
        self.len = 0;
    }

    pub fn bytes(&self) -> usize {
        self.keys.bytes()
            + self.heads.bytes()
            + self.arena.bytes()
            + self.slots.bytes()
            + self.free.capacity() * 4
            + self.row_table.bytes()
    }
}

/// Byte string that stores up to 22 bytes inline, for ordered maps with short keys.
#[derive(Clone)]
pub enum Bytes {
    Inline(u8, [u8; 22]),
    Heap(Box<[u8]>),
}

impl Bytes {
    pub fn new(bytes: &[u8]) -> Self {
        if bytes.len() <= 22 {
            let mut buf = [0; 22];
            buf[..bytes.len()].copy_from_slice(bytes);
            Bytes::Inline(bytes.len() as u8, buf)
        } else {
            Bytes::Heap(bytes.into())
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        match self {
            Bytes::Inline(len, buf) => &buf[..usize::from(*len)],
            Bytes::Heap(b) => b,
        }
    }
}

impl Borrow<[u8]> for Bytes {
    fn borrow(&self) -> &[u8] {
        self.as_slice()
    }
}

impl PartialEq for Bytes {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl Eq for Bytes {}

impl PartialOrd for Bytes {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Bytes {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.as_slice().cmp(other.as_slice())
    }
}

/// Ordered multiset of byte strings.
#[derive(Default)]
pub struct Ordered {
    map: BTreeMap<Bytes, i64>,
    heap: usize,
}

impl Ordered {
    pub fn add(&mut self, key: &[u8], w: i64) {
        if let Some(weight) = self.map.get_mut(key) {
            *weight += w;
            if *weight == 0 {
                self.map.remove(key);
                self.heap -= if key.len() > 22 { key.len() } else { 0 };
            }
        } else if w != 0 {
            self.heap += if key.len() > 22 { key.len() } else { 0 };
            self.map.insert(Bytes::new(key), w);
        }
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&[u8], i64)> {
        self.map.iter().map(|(k, w)| (k.as_slice(), *w))
    }

    /// Entries that start with `prefix`.
    pub fn prefix(&self, prefix: &[u8]) -> impl DoubleEndedIterator<Item = (&[u8], i64)> {
        use std::ops::Bound::*;
        // The smallest string above everything with this prefix: drop trailing 0xFF, then add one.
        let mut end = prefix.to_vec();
        while end.last() == Some(&0xFF) {
            end.pop();
        }
        if let Some(last) = end.last_mut() {
            *last += 1;
        }
        let upper = if end.is_empty() { Unbounded } else { Excluded(&end[..]) };
        self.map.range::<[u8], _>((Included(prefix), upper)).map(|(k, w)| (k.as_slice(), *w))
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.heap = 0;
    }

    /// Estimate: B-tree nodes are about two thirds full.
    pub fn bytes(&self) -> usize {
        self.map.len() * size_of::<(Bytes, i64)>() * 3 / 2 + self.heap
    }
}

/// Walks two ordered iterators in step and yields (key, weight in `old`, weight in `delta`).
pub fn merge<'a>(
    old: impl Iterator<Item = (&'a [u8], i64)>,
    delta: impl Iterator<Item = (&'a [u8], i64)>,
    descending: bool,
) -> impl Iterator<Item = (&'a [u8], i64, i64)> {
    let (mut old, mut delta) = (old.peekable(), delta.peekable());
    std::iter::from_fn(move || {
        let order = match (old.peek(), delta.peek()) {
            (None, None) => return None,
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (Some(a), Some(b)) if descending => b.0.cmp(a.0),
            (Some(a), Some(b)) => a.0.cmp(b.0),
        };
        let left = if order.is_le() { old.next() } else { None };
        let right = if order.is_ge() { delta.next() } else { None };
        let key = left.or(right)?.0;
        Some((key, left.map_or(0, |x| x.1), right.map_or(0, |x| x.1)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Small deterministic generator so the core needs no dev-dependency.
    struct Rng(u64);
    impl Rng {
        fn below(&mut self, n: u64) -> u64 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % n
        }
    }

    /// Random updates against a HashMap model, with skew so that both the scanned and the hashed path run.
    #[test]
    fn index_matches_a_model_under_random_updates() {
        let mut rng = Rng(7);
        let mut index = Index::default();
        let mut model: HashMap<(Vec<u8>, Vec<u8>), i64> = HashMap::new();
        for round in 0..40_000 {
            let key = vec![b'k', if rng.below(2) == 0 { 0 } else { rng.below(50) as u8 }];
            let row = vec![b'r'; rng.below(3) as usize].into_iter().chain([rng.below(90) as u8]).collect::<Vec<_>>();
            // Shrinking phases exercise unlink, id reuse and key removal.
            let w = if (round / 5000) % 2 == 0 {
                rng.below(3) as i64 - 1
            } else {
                -model.get(&(key.clone(), row.clone())).copied().unwrap_or(0)
            };
            index.update(&key, &row, w);
            let entry = model.entry((key, row)).or_default();
            *entry += w;
        }
        model.retain(|_, w| *w != 0);
        assert_eq!(index.len(), model.len());
        let seen: HashMap<_, _> = index.iter().map(|(k, r, w)| ((k.to_vec(), r.to_vec()), w)).collect();
        assert_eq!(seen, model);
        let mut totals: HashMap<Vec<u8>, i64> = HashMap::new();
        for ((k, r), w) in &model {
            *totals.entry(k.clone()).or_default() += w;
            assert_eq!(index.row_weight(index.find(k).unwrap(), r), *w);
        }
        for (k, total) in totals {
            let id = index.find(&k).unwrap();
            assert_eq!(index.weight(id), total);
            assert_eq!(index.rows(id).map(|(_, w)| w).sum::<i64>(), total);
        }
        for ((k, r), w) in model {
            index.update(&k, &r, -w);
        }
        assert!(index.is_empty() && index.keys.is_empty() && index.row_table.len() == 0);
    }

    /// Growing is spread over many inserts; lookups and removals in between must see old and new table as one.
    #[test]
    fn hash_index_matches_a_model_while_it_grows() {
        let mut rng = Rng(11);
        let mut index = HashIndex::default();
        let mut present = Vec::new();
        let mut growing = 0;
        // Few distinct hashes give long clusters, also across the end of the table.
        let hash_of = |id: u32| if id.is_multiple_of(5) { u32::MAX - id % 40 } else { hash(&id.to_le_bytes()) };
        for id in 0..60_000u32 {
            index.insert(hash_of(id), id);
            present.push(id);
            growing += usize::from(index.old.len > 0);
            if rng.below(3) == 0 {
                let gone = present.swap_remove(rng.below(present.len() as u64) as usize);
                index.remove(hash_of(gone), gone);
                assert_eq!(index.find(hash_of(gone), |i| i == gone), None);
            }
            let probe = present[rng.below(present.len() as u64) as usize];
            assert_eq!(index.find(hash_of(probe), |i| i == probe), Some(probe));
        }
        assert!(growing > 1000, "the test must run into tables that are half moved");
        assert_eq!(index.len(), present.len());
        for id in present {
            index.remove(hash_of(id), id);
        }
        assert_eq!(index.len(), 0);
    }

    #[test]
    fn rows_longer_than_a_page_and_rows_after_them_survive() {
        let mut index = Index::default();
        let sizes = [10, Arena::PAGE - 40, 100, Arena::PAGE + 1, 5, 3 * Arena::PAGE, 0, 7];
        for (i, n) in sizes.iter().enumerate() {
            index.update(&[i as u8], &vec![i as u8; *n], 1);
        }
        for (i, n) in sizes.iter().enumerate() {
            let k = index.find(&[i as u8]).unwrap();
            assert_eq!(index.rows(k).next().unwrap().0, vec![i as u8; *n]);
        }
    }

    #[test]
    fn freed_space_is_reused() {
        let mut index = Index::default();
        for i in 0..100_000u32 {
            index.update(&i.to_be_bytes(), &[1; 40], 1);
            index.update(&i.to_be_bytes(), &[1; 40], -1);
        }
        assert!(index.bytes() < 4096, "{}", index.bytes());
    }

    #[test]
    fn merge_yields_every_key_once_in_order() {
        let (mut a, mut b) = (Ordered::default(), Ordered::default());
        a.add(b"a", 1);
        a.add(b"c", 2);
        b.add(b"b", 1);
        b.add(b"c", -2);
        let up: Vec<_> = merge(a.iter(), b.iter(), false).collect();
        assert_eq!(up, vec![(&b"a"[..], 1, 0), (&b"b"[..], 0, 1), (&b"c"[..], 2, -2)]);
        let down: Vec<_> = merge(a.iter().rev(), b.iter().rev(), true).collect();
        assert_eq!(down, vec![(&b"c"[..], 2, -2), (&b"b"[..], 0, 1), (&b"a"[..], 1, 0)]);
    }
}
