//! Incremental dirty-chunk Merkle BLAKE3 state hasher (INV-04).
//!
//! Partitions world state into logical chunks, caching each chunk's 32-byte BLAKE3 digest and a
//! `dirty` flag. Calling [`DirtyChunkHasher::compute_root`] re-hashes ONLY dirty chunks (using
//! Rayon parallel hashing when many chunks are dirty and hardware NEON BLAKE3) and combines all
//! chunk digests into a canonical binary Merkle root that is 100% bit-identical to a fresh full
//! hash across thread counts and save/reload boundaries.

use crate::CanonicalHasher;
use rayon::prelude::*;

/// Incremental dirty-chunk Merkle tree backed by hardware-accelerated BLAKE3.
#[derive(Debug, Clone, Default)]
pub struct DirtyChunkHasher {
    chunk_hashes: Vec<[u8; 32]>,
    dirty: Vec<bool>,
    cached_root: Option<[u8; 32]>,
}

impl DirtyChunkHasher {
    pub fn new(chunk_count: usize) -> Self {
        Self {
            chunk_hashes: vec![[0u8; 32]; chunk_count],
            dirty: vec![true; chunk_count],
            cached_root: None,
        }
    }

    pub fn resize(&mut self, chunk_count: usize) {
        if self.chunk_hashes.len() != chunk_count {
            self.chunk_hashes.resize(chunk_count, [0u8; 32]);
            self.dirty.resize(chunk_count, true);
            self.cached_root = None;
        }
    }

    #[inline]
    pub fn chunk_count(&self) -> usize {
        self.chunk_hashes.len()
    }

    #[inline]
    pub fn mark_dirty(&mut self, chunk_idx: usize) {
        if let Some(slot) = self.dirty.get_mut(chunk_idx) {
            *slot = true;
            self.cached_root = None;
        }
    }

    pub fn mark_all_dirty(&mut self) {
        self.dirty.fill(true);
        self.cached_root = None;
    }

    pub fn dirty_count(&self) -> usize {
        self.dirty.iter().filter(|&&d| d).count()
    }

    /// Re-hash only dirty chunks using `hash_chunk(chunk_idx, &mut CanonicalHasher)` and compute
    /// the canonical binary Merkle root. Deterministic across 1..N threads.
    pub fn compute_root<F>(&mut self, parallel_threads: usize, hash_chunk: F) -> [u8; 32]
    where
        F: Fn(usize, &mut CanonicalHasher) + Sync,
    {
        if let Some(root) = self.cached_root {
            return root;
        }
        let dirty_indices: Vec<usize> = self
            .dirty
            .iter()
            .enumerate()
            .filter_map(|(i, &d)| d.then_some(i))
            .collect();

        if parallel_threads > 1 && dirty_indices.len() >= 32 {
            let computed: Vec<(usize, [u8; 32])> = dirty_indices
                .par_iter()
                .map(|&idx| {
                    let mut h = CanonicalHasher::new();
                    h.write_u32(idx as u32);
                    hash_chunk(idx, &mut h);
                    (idx, h.finalize())
                })
                .collect();
            for (idx, digest) in computed {
                self.chunk_hashes[idx] = digest;
                self.dirty[idx] = false;
            }
        } else {
            for idx in dirty_indices {
                let mut h = CanonicalHasher::new();
                h.write_u32(idx as u32);
                hash_chunk(idx, &mut h);
                self.chunk_hashes[idx] = h.finalize();
                self.dirty[idx] = false;
            }
        }

        let root = merkle_root_from_leaves(&self.chunk_hashes);
        self.cached_root = Some(root);
        root
    }
}

/// Deterministic canonical binary Merkle tree root over an ordered slice of 32-byte BLAKE3 leaves.
pub fn merkle_root_from_leaves(leaves: &[[u8; 32]]) -> [u8; 32] {
    if leaves.is_empty() {
        return *blake3::hash(b"soc-empty-merkle").as_bytes();
    }
    if leaves.len() == 1 {
        return leaves[0];
    }
    let mut level: Vec<[u8; 32]> = leaves.to_vec();
    let mut next: Vec<[u8; 32]> = Vec::with_capacity(level.len().div_ceil(2));
    while level.len() > 1 {
        next.clear();
        let mut i = 0;
        while i < level.len() {
            let mut h = blake3::Hasher::new();
            h.update(&[0x01]);
            h.update(&level[i]);
            if i + 1 < level.len() {
                h.update(&level[i + 1]);
            } else {
                // Odd leaf promoted cleanly with domain separator so padding is unambiguous.
                h.update(&[0xFF]);
            }
            next.push(*h.finalize().as_bytes());
            i += 2;
        }
        std::mem::swap(&mut level, &mut next);
    }
    level[0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_dirty_chunk_hash_matches_fresh_full_hash_bit_for_bit() {
        let mut data: Vec<u64> = (0..128).map(|i| i * 31 + 7).collect();
        let chunks = 16usize;
        let per_chunk = data.len() / chunks;

        let mut inc = DirtyChunkHasher::new(chunks);
        let r0 = inc.compute_root(4, |ci, h| {
            for &v in &data[ci * per_chunk..(ci + 1) * per_chunk] {
                h.write_u64(v);
            }
        });
        assert_eq!(inc.dirty_count(), 0);

        // Mutate a single chunk and update incrementally.
        data[3 * per_chunk + 2] = 999_999;
        inc.mark_dirty(3);
        let r_inc = inc.compute_root(1, |ci, h| {
            for &v in &data[ci * per_chunk..(ci + 1) * per_chunk] {
                h.write_u64(v);
            }
        });
        assert_ne!(r0, r_inc);

        // Fresh full hash (simulating reload) must be 100% bit-identical.
        let mut fresh = DirtyChunkHasher::new(chunks);
        let r_fresh = fresh.compute_root(8, |ci, h| {
            for &v in &data[ci * per_chunk..(ci + 1) * per_chunk] {
                h.write_u64(v);
            }
        });
        assert_eq!(r_inc, r_fresh);
    }
}
