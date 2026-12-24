//! Cache-aligned (`128 B`) Structure-of-Arrays storage, generational slot handles,
//! Morton Z-order flat uniform spatial grids, and deterministic Union-Find island partitioning.
//!
//! Zero `unsafe_code` — alignment is enforced safely via `#[repr(C, align(128))]` cache-line blocks
//! matching Apple Silicon's 128-byte L1/L2 cache line size.

use serde::{Deserialize, Serialize};

/// Number of `f32` lanes per 128-byte Apple Silicon cache line.
pub const CACHE_LINE_F32_LANES: usize = 32;
/// Number of `f64` lanes per 128-byte Apple Silicon cache line.
pub const CACHE_LINE_F64_LANES: usize = 16;

/// One 128-byte cache-line-aligned block of 32 `f32` values.
#[repr(C, align(128))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CacheLineF32(pub [f32; CACHE_LINE_F32_LANES]);

impl Default for CacheLineF32 {
    fn default() -> Self {
        Self([0.0; CACHE_LINE_F32_LANES])
    }
}

/// One 128-byte cache-line-aligned block of 16 `f64` values.
#[repr(C, align(128))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CacheLineF64(pub [f64; CACHE_LINE_F64_LANES]);

impl Default for CacheLineF64 {
    fn default() -> Self {
        Self([0.0; CACHE_LINE_F64_LANES])
    }
}

/// Contiguous `128 B`-aligned SoA column of `f32` scalars.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AlignedF32Column {
    blocks: Vec<CacheLineF32>,
    len: usize,
}

impl AlignedF32Column {
    pub fn with_len(len: usize, fill: f32) -> Self {
        let block_count = len.div_ceil(CACHE_LINE_F32_LANES);
        let mut blocks = vec![CacheLineF32([fill; CACHE_LINE_F32_LANES]); block_count];
        if let Some(last) = blocks.last_mut() {
            let rem = len % CACHE_LINE_F32_LANES;
            if rem != 0 {
                for slot in &mut last.0[rem..] {
                    *slot = 0.0;
                }
            }
        }
        Self { blocks, len }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn get(&self, idx: usize) -> f32 {
        self.blocks[idx / CACHE_LINE_F32_LANES].0[idx % CACHE_LINE_F32_LANES]
    }

    #[inline]
    pub fn set(&mut self, idx: usize, val: f32) {
        self.blocks[idx / CACHE_LINE_F32_LANES].0[idx % CACHE_LINE_F32_LANES] = val;
    }

    #[inline]
    pub fn blocks(&self) -> &[CacheLineF32] {
        &self.blocks
    }

    #[inline]
    pub fn blocks_mut(&mut self) -> &mut [CacheLineF32] {
        &mut self.blocks
    }

    pub fn push(&mut self, val: f32) {
        let block_idx = self.len / CACHE_LINE_F32_LANES;
        let lane = self.len % CACHE_LINE_F32_LANES;
        if block_idx >= self.blocks.len() {
            self.blocks.push(CacheLineF32::default());
        }
        self.blocks[block_idx].0[lane] = val;
        self.len += 1;
    }
}

/// Contiguous `128 B`-aligned SoA column of `f64` scalars.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AlignedF64Column {
    blocks: Vec<CacheLineF64>,
    len: usize,
}

impl AlignedF64Column {
    pub fn with_len(len: usize, fill: f64) -> Self {
        let block_count = len.div_ceil(CACHE_LINE_F64_LANES);
        let mut blocks = vec![CacheLineF64([fill; CACHE_LINE_F64_LANES]); block_count];
        if let Some(last) = blocks.last_mut() {
            let rem = len % CACHE_LINE_F64_LANES;
            if rem != 0 {
                for slot in &mut last.0[rem..] {
                    *slot = 0.0;
                }
            }
        }
        Self { blocks, len }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn get(&self, idx: usize) -> f64 {
        self.blocks[idx / CACHE_LINE_F64_LANES].0[idx % CACHE_LINE_F64_LANES]
    }

    #[inline]
    pub fn set(&mut self, idx: usize, val: f64) {
        self.blocks[idx / CACHE_LINE_F64_LANES].0[idx % CACHE_LINE_F64_LANES] = val;
    }

    #[inline]
    pub fn blocks(&self) -> &[CacheLineF64] {
        &self.blocks
    }

    #[inline]
    pub fn blocks_mut(&mut self) -> &mut [CacheLineF64] {
        &mut self.blocks
    }
}

/// Dense 32-bit generational handle for `O(1)` SoA archetype lookup without ABA hazards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SlotHandle {
    pub index: u32,
    pub generation: u32,
}

impl SlotHandle {
    pub const INVALID: Self = Self {
        index: u32::MAX,
        generation: 0,
    };

    #[inline]
    pub const fn new(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    #[inline]
    pub const fn is_valid(self) -> bool {
        self.index != u32::MAX
    }
}

/// Dense generational arena storing items contiguously with deterministic slot reuse.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlotArena<T> {
    slots: Vec<Option<T>>,
    generations: Vec<u32>,
    free_list: Vec<u32>,
    live_count: usize,
}

impl<T> Default for SlotArena<T> {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            generations: Vec::new(),
            free_list: Vec::new(),
            live_count: 0,
        }
    }
}

impl<T> SlotArena<T> {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            slots: Vec::with_capacity(cap),
            generations: Vec::with_capacity(cap),
            free_list: Vec::new(),
            live_count: 0,
        }
    }

    pub fn insert(&mut self, value: T) -> SlotHandle {
        self.live_count += 1;
        if let Some(idx) = self.free_list.pop() {
            let i = idx as usize;
            self.slots[i] = Some(value);
            SlotHandle::new(idx, self.generations[i])
        } else {
            let idx = self.slots.len() as u32;
            self.slots.push(Some(value));
            self.generations.push(1);
            SlotHandle::new(idx, 1)
        }
    }

    #[inline]
    pub fn get(&self, handle: SlotHandle) -> Option<&T> {
        let i = handle.index as usize;
        if i < self.slots.len() && self.generations[i] == handle.generation {
            self.slots[i].as_ref()
        } else {
            None
        }
    }

    #[inline]
    pub fn get_mut(&mut self, handle: SlotHandle) -> Option<&mut T> {
        let i = handle.index as usize;
        if i < self.slots.len() && self.generations[i] == handle.generation {
            self.slots[i].as_mut()
        } else {
            None
        }
    }

    pub fn remove(&mut self, handle: SlotHandle) -> Option<T> {
        let i = handle.index as usize;
        if i < self.slots.len() && self.generations[i] == handle.generation {
            let val = self.slots[i].take()?;
            self.generations[i] = self.generations[i].wrapping_add(1).max(1);
            self.free_list.push(handle.index);
            self.live_count -= 1;
            Some(val)
        } else {
            None
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.live_count
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.live_count == 0
    }
}

/// 2D Morton Z-order bit-interleaving (`x, y` in `0..65536`) for spatially coherent flat cell lookup.
#[inline]
pub const fn morton_encode_2d(x: u16, y: u16) -> u32 {
    part1by1(x as u32) | (part1by1(y as u32) << 1)
}

#[inline]
const fn part1by1(mut n: u32) -> u32 {
    n &= 0x0000_FFFF;
    n = (n | (n << 8)) & 0x00FF_00FF;
    n = (n | (n << 4)) & 0x0F0F_0F0F;
    n = (n | (n << 2)) & 0x3333_3333;
    n = (n | (n << 1)) & 0x5555_5555;
    n
}

/// Zero-allocation CSR flat uniform spatial grid indexed by Morton Z-order cells.
/// Eliminates all `BTreeSet` / `Vec<Vec<_>>` spatial pointer chasing on hot ticks.
#[derive(Debug, Clone, Default)]
pub struct FlatSpatialGrid {
    grid_size: u16,
    morton_cap: usize,
    patch_size_m: f64,
    /// Prefix sums of length `morton_cap + 1`.
    cell_offsets: Vec<u32>,
    /// Write cursors reused across rebuilds (zero heap allocation in steady state).
    write_cursors: Vec<u32>,
    /// Flat contiguous array of `(entity_index, x_m, y_m)` packed by Morton cell.
    entries: Vec<(u32, f64, f64)>,
}

impl FlatSpatialGrid {
    pub fn new(grid_size: u16, patch_size_m: f64) -> Self {
        let side_pow2 = usize::from(grid_size).next_power_of_two().max(1);
        let morton_cap = side_pow2 * side_pow2;
        Self {
            grid_size,
            morton_cap,
            patch_size_m: patch_size_m.max(1e-6),
            cell_offsets: vec![0; morton_cap + 1],
            write_cursors: vec![0; morton_cap],
            entries: Vec::new(),
        }
    }

    #[inline]
    fn cell_key(&self, x_m: f64, y_m: f64) -> usize {
        let max_i = i64::from(self.grid_size.saturating_sub(1));
        let gx = ((x_m / self.patch_size_m).floor() as i64).clamp(0, max_i) as u16;
        let gy = ((y_m / self.patch_size_m).floor() as i64).clamp(0, max_i) as u16;
        morton_encode_2d(gx, gy) as usize
    }

    /// Rebuild the flat CSR grid in two linear passes with zero heap allocations after warmup.
    pub fn rebuild(&mut self, grid_size: u16, patch_size_m: f64, items: &[(u32, f64, f64)]) {
        let side_pow2 = usize::from(grid_size).next_power_of_two().max(1);
        let morton_cap = side_pow2 * side_pow2;
        if self.morton_cap != morton_cap || self.grid_size != grid_size {
            self.grid_size = grid_size;
            self.morton_cap = morton_cap;
            self.cell_offsets.resize(morton_cap + 1, 0);
            self.write_cursors.resize(morton_cap, 0);
        }
        self.patch_size_m = patch_size_m.max(1e-6);
        self.cell_offsets.fill(0);

        // Pass 1: count per Morton cell.
        for &(_, x, y) in items {
            let k = self.cell_key(x, y);
            self.cell_offsets[k + 1] += 1;
        }
        // Prefix sum -> cell start offsets.
        let mut sum = 0u32;
        for c in 0..self.morton_cap {
            sum += self.cell_offsets[c + 1];
            self.cell_offsets[c + 1] = sum;
            self.write_cursors[c] = self.cell_offsets[c];
        }

        // Pass 2: scatter into contiguous entries buffer.
        self.entries.resize(items.len(), (0, 0.0, 0.0));
        for &(id, x, y) in items {
            let k = self.cell_key(x, y);
            let dst = self.write_cursors[k] as usize;
            self.entries[dst] = (id, x, y);
            self.write_cursors[k] += 1;
        }
    }

    /// Append all entity indices within Euclidean `radius_m` of `(x_m, y_m)` into `out`.
    pub fn query_radius(&self, x_m: f64, y_m: f64, radius_m: f64, out: &mut Vec<u32>) {
        out.clear();
        if self.entries.is_empty() || self.grid_size == 0 {
            return;
        }
        let r2 = radius_m * radius_m;
        let max_i = i64::from(self.grid_size - 1);
        let min_gx = (((x_m - radius_m) / self.patch_size_m).floor() as i64).clamp(0, max_i) as u16;
        let max_gx = (((x_m + radius_m) / self.patch_size_m).floor() as i64).clamp(0, max_i) as u16;
        let min_gy = (((y_m - radius_m) / self.patch_size_m).floor() as i64).clamp(0, max_i) as u16;
        let max_gy = (((y_m + radius_m) / self.patch_size_m).floor() as i64).clamp(0, max_i) as u16;

        for gy in min_gy..=max_gy {
            for gx in min_gx..=max_gx {
                let k = morton_encode_2d(gx, gy) as usize;
                let start = self.cell_offsets[k] as usize;
                let end = self.cell_offsets[k + 1] as usize;
                for &(id, ex, ey) in &self.entries[start..end] {
                    let dx = ex - x_m;
                    let dy = ey - y_m;
                    if dx * dx + dy * dy <= r2 {
                        out.push(id);
                    }
                }
            }
        }
    }

    /// Return the slice of entries inside patch `(gx, gy)`.
    #[inline]
    pub fn cell_entries(&self, gx: u16, gy: u16) -> &[(u32, f64, f64)] {
        if gx >= self.grid_size || gy >= self.grid_size {
            return &[];
        }
        let k = morton_encode_2d(gx, gy) as usize;
        let start = self.cell_offsets[k] as usize;
        let end = self.cell_offsets[k + 1] as usize;
        &self.entries[start..end]
    }
}

/// Deterministic incremental Union-Find partitioning connected networks (thermal contact clusters,
/// hydraulic pipes, mechanical linkages, MNA electrical loops) into contiguous per-island CSR
/// buffers sorted strictly by canonical minimum member ID for lock-free Rayon parallel stepping.
#[derive(Debug, Clone, Default)]
pub struct IslandPartition {
    parent: Vec<u32>,
    rank: Vec<u8>,
    island_offsets: Vec<u32>,
    island_members: Vec<u32>,
}

impl IslandPartition {
    pub fn reset(&mut self, node_count: usize) {
        self.parent.clear();
        self.parent.extend(0..node_count as u32);
        self.rank.clear();
        self.rank.resize(node_count, 0);
        self.island_offsets.clear();
        self.island_members.clear();
    }

    #[inline]
    pub fn find(&mut self, mut x: u32) -> u32 {
        while self.parent[x as usize] != x {
            let gp = self.parent[self.parent[x as usize] as usize];
            self.parent[x as usize] = gp;
            x = gp;
        }
        x
    }

    #[inline]
    pub fn union(&mut self, a: u32, b: u32) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return;
        }
        let (low, high) = if self.rank[ra as usize] < self.rank[rb as usize] {
            (rb, ra)
        } else {
            (ra, rb)
        };
        self.parent[high as usize] = low;
        if self.rank[low as usize] == self.rank[high as usize] {
            self.rank[low as usize] = self.rank[low as usize].saturating_add(1);
        }
    }

    /// Finalize connected components into contiguous CSR slices ordered by ascending minimum node ID.
    /// `include_singletons`: when `false`, isolated nodes of size 1 are skipped (O(0) island work).
    pub fn build_islands(&mut self, include_singletons: bool) {
        let n = self.parent.len();
        let mut root_to_island = vec![u32::MAX; n];
        let mut counts: Vec<u32> = Vec::new();
        let mut roots_of_nodes = vec![0u32; n];

        for (i, slot) in roots_of_nodes.iter_mut().enumerate() {
            let r = self.find(i as u32);
            *slot = r;
        }

        // Count sizes per root first so we can optionally skip singletons deterministically.
        let mut root_size = vec![0u32; n];
        for &r in &roots_of_nodes {
            root_size[r as usize] += 1;
        }

        // Assign island IDs in strictly ascending node order (deterministic canonical island IDs).
        for &raw_r in &roots_of_nodes {
            let r = raw_r as usize;
            if !include_singletons && root_size[r] < 2 {
                continue;
            }
            if root_to_island[r] == u32::MAX {
                let id = counts.len() as u32;
                root_to_island[r] = id;
                counts.push(root_size[r]);
            }
        }

        self.island_offsets.clear();
        self.island_offsets.reserve(counts.len() + 1);
        let mut total = 0u32;
        self.island_offsets.push(0);
        for &c in &counts {
            total += c;
            self.island_offsets.push(total);
        }

        let mut cursors = self.island_offsets[..counts.len()].to_vec();
        self.island_members.resize(total as usize, 0);
        for (node, &r) in roots_of_nodes.iter().enumerate() {
            let isl = root_to_island[r as usize];
            if isl != u32::MAX {
                let dst = cursors[isl as usize] as usize;
                self.island_members[dst] = node as u32;
                cursors[isl as usize] += 1;
            }
        }
    }

    #[inline]
    pub fn island_count(&self) -> usize {
        self.island_offsets.len().saturating_sub(1)
    }

    #[inline]
    pub fn island(&self, island_idx: usize) -> &[u32] {
        let start = self.island_offsets[island_idx] as usize;
        let end = self.island_offsets[island_idx + 1] as usize;
        &self.island_members[start..end]
    }
}

impl<T> SlotArena<T> {
    pub fn new() -> Self {
        Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_line_alignment_is_exact_128_bytes() {
        assert_eq!(std::mem::align_of::<CacheLineF32>(), 128);
        assert_eq!(std::mem::size_of::<CacheLineF32>(), 128);
        assert_eq!(std::mem::align_of::<CacheLineF64>(), 128);
        assert_eq!(std::mem::size_of::<CacheLineF64>(), 128);

        let mut col = AlignedF32Column::with_len(100, 3.25);
        assert_eq!(col.len(), 100);
        col.set(99, 7.5);
        assert_eq!(col.get(0), 3.25);
        assert_eq!(col.get(99), 7.5);
    }

    #[test]
    fn slot_arena_prevents_stale_handle_aba() {
        let mut arena = SlotArena::new();
        let h1 = arena.insert(42u32);
        assert_eq!(arena.get(h1), Some(&42));
        assert_eq!(arena.remove(h1), Some(42));
        assert_eq!(arena.get(h1), None);
        let h2 = arena.insert(99u32);
        assert_eq!(h2.index, h1.index);
        assert_ne!(h2.generation, h1.generation);
        assert_eq!(arena.get(h1), None);
        assert_eq!(arena.get(h2), Some(&99));
    }

    #[test]
    fn flat_spatial_grid_finds_exact_radius_neighbors() {
        let mut grid = FlatSpatialGrid::new(64, 16.0);
        let pts = [(0, 100.0, 100.0), (1, 104.0, 103.0), (2, 160.0, 100.0), (3, 101.0, 99.0)];
        grid.rebuild(64, 16.0, &pts);
        let mut hits = Vec::new();
        grid.query_radius(100.0, 100.0, 6.0, &mut hits);
        hits.sort_unstable();
        assert_eq!(hits, vec![0, 1, 3]);
    }

    #[test]
    fn island_partition_is_deterministic_and_contiguous() {
        let mut part = IslandPartition::default();
        part.reset(6);
        part.union(4, 2);
        part.union(0, 5);
        part.build_islands(false);
        assert_eq!(part.island_count(), 2);
        assert_eq!(part.island(0), &[0, 5]);
        assert_eq!(part.island(1), &[2, 4]);
    }
}
