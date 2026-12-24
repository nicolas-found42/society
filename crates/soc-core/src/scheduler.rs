//! LIQSS (Linearly Implicit Quantized State Systems) state-quantized stepping,
//! hierarchical bucketed calendar queue, and Factorio-style analytical sleep/arrival horizons.
//!
//! Calm patches, cold objects, and steady-trajectory agents incur `O(0)` per-tick cost until
//! a quantized state threshold crossing (`ΔQ`), arrival horizon, or external contact wakes them.

use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// Canonical entity domain for deterministic tie-breaking in the event calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum EntityKind {
    Patch = 0,
    Assembly = 1,
    Human = 2,
    Island = 3,
}

/// Reason an entity woke from sleep or was scheduled into the calendar queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WakeReason {
    QuantumCrossed,
    ArrivalHorizon,
    ContactInterrupt,
    PeriodicSync,
}

/// Canonical wake ordering key: earliest microsecond timestamp first, then kind, then entity ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct WakeKey {
    pub wake_us: u64,
    pub kind: EntityKind,
    pub entity_id: u32,
}

/// Linearly Implicit Quantized State System (LIQSS) state variable tracking an exact exponential
/// relaxation envelope `x'(t) = (x_eq - x(t)) / tau` with state quantum `delta_q`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LiqssVar {
    pub x: f64,
    pub q: f64,
    pub quantum_dq: f64,
    pub last_update_s: f64,
    pub next_wake_s: f64,
}

impl LiqssVar {
    pub const fn new(initial: f64, quantum_dq: f64, now_s: f64) -> Self {
        Self {
            x: initial,
            q: initial,
            quantum_dq,
            last_update_s: now_s,
            next_wake_s: now_s,
        }
    }

    /// Analytically catch up `x` from `last_update_s` to `now_s` under relaxation toward `x_eq`
    /// with time constant `tau_s`, update quantized state `q`, and compute the next wake horizon.
    pub fn catch_up_and_schedule(&mut self, now_s: f64, x_eq: f64, tau_s: f64, max_horizon_s: f64) -> f64 {
        let dt = (now_s - self.last_update_s).max(0.0);
        if dt > 0.0 && tau_s > 0.0 {
            let decay = (-dt / tau_s).exp();
            self.x = x_eq + (self.x - x_eq) * decay;
        }
        self.q = self.x;
        self.last_update_s = now_s;

        let gap = (x_eq - self.x).abs();
        let dq = self.quantum_dq.max(1e-9);
        if gap <= dq || tau_s <= 0.0 {
            // Equilibrium reached within quantum ΔQ -> sleep until max_horizon_s (O(0) intermediate work).
            self.next_wake_s = now_s + max_horizon_s;
        } else {
            // Exact time until |x(t) - q| crosses ΔQ: gap * (1 - exp(-dt/tau)) = dq.
            let frac = (1.0 - dq / gap).clamp(1e-9, 1.0 - 1e-12);
            let dt_wake = (-tau_s * frac.ln()).clamp(1.0, max_horizon_s);
            self.next_wake_s = now_s + dt_wake;
        }
        self.next_wake_s
    }

    /// Instantaneously evaluate `x` at `now_s` without mutating scheduled state (analytical read).
    #[inline]
    pub fn sample_at(&self, now_s: f64, x_eq: f64, tau_s: f64) -> f64 {
        let dt = (now_s - self.last_update_s).max(0.0);
        if dt <= 0.0 || tau_s <= 0.0 {
            self.x
        } else {
            x_eq + (self.x - x_eq) * (-dt / tau_s).exp()
        }
    }
}

/// Hierarchical bucketed calendar queue combining `O(1)` near-horizon buckets (64 buckets of 60 s)
/// with a deterministic min-heap for macro horizons.
#[derive(Debug, Clone)]
pub struct CalendarQueue {
    base_us: u64,
    bucket_span_us: u64,
    near_buckets: Vec<Vec<WakeKey>>,
    far_heap: BinaryHeap<Reverse<WakeKey>>,
}

impl Default for CalendarQueue {
    fn default() -> Self {
        Self::new(64, 60_000_000)
    }
}

impl CalendarQueue {
    pub fn new(num_buckets: usize, bucket_span_us: u64) -> Self {
        let nb = num_buckets.max(4);
        Self {
            base_us: 0,
            bucket_span_us: bucket_span_us.max(1),
            near_buckets: vec![Vec::new(); nb],
            far_heap: BinaryHeap::new(),
        }
    }

    pub fn clear(&mut self) {
        self.base_us = 0;
        for b in &mut self.near_buckets {
            b.clear();
        }
        self.far_heap.clear();
    }

    #[inline]
    pub fn schedule(&mut self, key: WakeKey) {
        let nb = self.near_buckets.len() as u64;
        let window_us = nb * self.bucket_span_us;
        if key.wake_us >= self.base_us && key.wake_us < self.base_us.saturating_add(window_us) {
            let idx = ((key.wake_us - self.base_us) / self.bucket_span_us) as usize;
            self.near_buckets[idx].push(key);
        } else {
            self.far_heap.push(Reverse(key));
        }
    }

    /// Pop every event with `wake_us <= now_us` in strictly canonical ascending `WakeKey` order.
    pub fn pop_due(&mut self, now_us: u64, out: &mut Vec<WakeKey>) {
        out.clear();
        let nb = self.near_buckets.len();
        let window_us = (nb as u64) * self.bucket_span_us;

        if now_us >= self.base_us {
            let max_bucket = (((now_us - self.base_us) / self.bucket_span_us) as usize).min(nb.saturating_sub(1));
            for bucket in &mut self.near_buckets[..=max_bucket] {
                let mut i = 0;
                while i < bucket.len() {
                    if bucket[i].wake_us <= now_us {
                        out.push(bucket.swap_remove(i));
                    } else {
                        i += 1;
                    }
                }
            }
        }

        while let Some(&Reverse(top)) = self.far_heap.peek() {
            if top.wake_us <= now_us {
                out.push(top);
                self.far_heap.pop();
            } else {
                break;
            }
        }

        // Advance calendar window if now_us passed the current near horizon.
        if now_us >= self.base_us.saturating_add(window_us) {
            self.base_us = now_us;
            // Re-bucket near entries from far_heap that now fall inside the new near window.
            let mut keep = Vec::new();
            while let Some(&Reverse(top)) = self.far_heap.peek() {
                if top.wake_us < self.base_us.saturating_add(window_us) {
                    self.far_heap.pop();
                    if top.wake_us <= now_us {
                        out.push(top);
                    } else {
                        let idx = ((top.wake_us - self.base_us) / self.bucket_span_us) as usize;
                        self.near_buckets[idx].push(top);
                    }
                } else {
                    break;
                }
            }
            for k in keep.drain(..) {
                self.far_heap.push(Reverse(k));
            }
        }

        out.sort_unstable();
        out.dedup();
    }
}

/// Bitset-backed sleep registry tracking wake horizons and sleep-skip telemetry.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SleepRegistry {
    /// Wake timestamp (sim-seconds) for each dense slot index.
    wake_at_s: Vec<f64>,
    /// Bitset (1 bit = sleeping, 0 = awake).
    sleeping_bits: Vec<u64>,
    pub skipped_sleeping: u64,
    pub woken_by_horizon: u64,
    pub woken_by_interrupt: u64,
}

impl SleepRegistry {
    pub fn ensure_len(&mut self, len: usize) {
        if self.wake_at_s.len() < len {
            self.wake_at_s.resize(len, 0.0);
        }
        let words = len.div_ceil(64);
        if self.sleeping_bits.len() < words {
            self.sleeping_bits.resize(words, 0);
        }
    }

    #[inline]
    pub fn put_to_sleep(&mut self, idx: usize, wake_at_s: f64) {
        self.ensure_len(idx + 1);
        self.wake_at_s[idx] = wake_at_s;
        self.sleeping_bits[idx / 64] |= 1u64 << (idx % 64);
    }

    #[inline]
    pub fn wake_interrupt(&mut self, idx: usize) {
        if idx < self.wake_at_s.len() {
            self.wake_at_s[idx] = 0.0;
            if (self.sleeping_bits[idx / 64] & (1u64 << (idx % 64))) != 0 {
                self.sleeping_bits[idx / 64] &= !(1u64 << (idx % 64));
                self.woken_by_interrupt += 1;
            }
        }
    }

    /// Check whether entity `idx` should run at `now_s`. Returns `false` (`O(0)` skip) while sleeping.
    #[inline]
    pub fn is_due(&mut self, idx: usize, now_s: f64) -> bool {
        if idx >= self.wake_at_s.len() {
            return true;
        }
        let word = self.sleeping_bits[idx / 64];
        let mask = 1u64 << (idx % 64);
        if (word & mask) == 0 {
            return true;
        }
        if now_s >= self.wake_at_s[idx] {
            self.sleeping_bits[idx / 64] = word & !mask;
            self.woken_by_horizon += 1;
            true
        } else {
            self.skipped_sleeping += 1;
            false
        }
    }

    pub fn sleeping_count(&self) -> usize {
        self.sleeping_bits.iter().map(|w| w.count_ones() as usize).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn liqss_var_sleeps_near_equilibrium_and_matches_closed_form() {
        let mut v = LiqssVar::new(300.0, 0.5, 0.0);
        let wake = v.catch_up_and_schedule(0.0, 290.0, 3600.0, 86_400.0);
        assert!(wake > 150.0 && wake < 220.0, "expected ~184s wake, got {wake}");
        let exact = 290.0 + 10.0 * (-wake / 3600.0).exp();
        v.catch_up_and_schedule(wake, 290.0, 3600.0, 86_400.0);
        assert!((v.x - exact).abs() < 1e-9);
        assert!((v.x - 299.5).abs() < 1e-6);

        // Once within quantum ΔQ of equilibrium, sleeps for the full max horizon.
        let mut calm = LiqssVar::new(290.2, 0.5, 100.0);
        let calm_wake = calm.catch_up_and_schedule(100.0, 290.0, 3600.0, 86_400.0);
        assert_eq!(calm_wake, 86_500.0);
    }

    #[test]
    fn calendar_queue_pops_due_events_in_canonical_order() {
        let mut q = CalendarQueue::default();
        q.schedule(WakeKey { wake_us: 300_000_000, kind: EntityKind::Human, entity_id: 2 });
        q.schedule(WakeKey { wake_us: 100_000_000, kind: EntityKind::Human, entity_id: 5 });
        q.schedule(WakeKey { wake_us: 100_000_000, kind: EntityKind::Patch, entity_id: 1 });
        q.schedule(WakeKey { wake_us: 9_000_000_000, kind: EntityKind::Assembly, entity_id: 9 });

        let mut out = Vec::new();
        q.pop_due(200_000_000, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].kind, EntityKind::Patch);
        assert_eq!(out[1].kind, EntityKind::Human);

        q.pop_due(10_000_000_000, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].entity_id, 2);
        assert_eq!(out[1].entity_id, 9);
    }

    #[test]
    fn sleep_registry_skips_until_horizon_or_interrupt() {
        let mut reg = SleepRegistry::default();
        reg.put_to_sleep(3, 1000.0);
        assert!(!reg.is_due(3, 500.0));
        assert_eq!(reg.skipped_sleeping, 1);
        assert!(reg.is_due(3, 1000.0));
        assert_eq!(reg.woken_by_horizon, 1);

        reg.put_to_sleep(7, 5000.0);
        reg.wake_interrupt(7);
        assert!(reg.is_due(7, 600.0));
        assert_eq!(reg.woken_by_interrupt, 1);
    }
}
