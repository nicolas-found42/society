# Benchmark & Verification Report — Twelve Humans

Measured on the reference machine (OQ-03):
- **Hardware:** Apple M5 Pro, 18 CPU cores, 48 GB RAM (51,539,607,552 bytes), arm64
- **OS:** macOS 27.0.1 (Build 26A434)
- **Toolchain:** `rustc 1.99.0`, `--release` (`opt-level = 3`, `lto = "thin"`, `codegen-units = 1`)

## Milestone 0 Hardware Benchmarks (Section 10 Budgets)

| Grid Size | Patches | Simulated Span | Wall Time | Speed (sim-yr / real-min) | Target | Step Cost | Patch Cost | Save Size | Save / Load |
| :-- | --: | --: | --: | --: | --: | --: | --: | --: | --: |
| 32 × 32 | 1,024 | 365.03 d (8,803 ticks) | 1.766 s | **34.0 sim-yr/min** | ≥ 1.0 | 200.6 µs/step | 0.196 µs/patch | 1,966.8 KB | 3.68 ms / 0.84 ms |
| 64 × 64 | 4,096 | 365.00 d (18,560 ticks) | 4.087 s | **14.7 sim-yr/min** | ≥ 1.0 | 220.2 µs/step | 0.054 µs/patch | 2,860.3 KB | 6.05 ms / 1.23 ms |

## Verification Gate Results

| Check | Command | Result |
| :-- | :-- | :-- |
| Material basis validation (200 rows) | `twelve-humans-cli validate-materials` | **PASS** (200 rows: 58 raw, 142 made, 10 fold-in candidates) |
| Determinism audit (INV-04) | `twelve-humans-cli determinism-audit --seed 42 --steps 200 --threads 8` | **PASS** (bit-identical BLAKE3 `4c2bf96ebcf2720d` across straight 1T, halfway save/reload, and 8T) |
| Tool-behavior fuzzer (INV-06) | `twelve-humans-cli fuzz-tools --trials 5000 --seed 2026` | **PASS** (5,000 / 5,000 random pairs satisfy cut force, crush waste, and control cost monotonicity) |
| Offscreen 2D viewer check | `twelve-humans-viewer --seed 42 --render-offscreen ... --offscreen-days 15` | **PASS** (deterministic 512×512 PNG verified) |
| Workspace unit tests & Clippy | `cargo test --workspace && cargo clippy --workspace --all-targets` | **PASS** (22/22 unit tests, 0 warnings with `-D warnings` & `-D clippy::all`) |

## Long-Horizon 30-Seed × 22-Year (8,030-Day) Sweep (Milestones 1–7)

Command: `twelve-humans-cli sweep --seeds 30 --days 8030 --grid-size 32 --with-distant-settlement`  
Wall time: **80.87 s** across 18 CPU cores (660 total simulated years).

| Metric / Milestone | Result | Exit Criterion |
| :-- | --: | :-- |
| Invariant failures (INV-01..07) | **0 / 30** | 0 / 30 |
| Extinctions | **23 / 30** | Valid mortality (not 0%, not 100%) |
| **M1 (v1: fire, cutting edge, shelter, winter store, gen-2 adult)** | **3 / 30 (10.0%)** | ≥ 1 in 10 and < 100% |
| **M2 (farming + taming + fired clay vessels)** | **3 / 30 (10.0%)** | Emergent in sweeps |
| **M3 (high heat: Cu ≥ 1,358 K / Fe ≥ 1,811 K)** | **25 / 30 Cu, 23 / 30 Fe** | Emergent in sweeps |
| **M4 (external recorded rules & summarized settlements)** | **30 / 30** | Recorded rules & conserved settlements |
| **M5 (non-muscle mechanical power + controlled voltage)** | **24 / 30** | Emergent in sweeps |
| **M6 (voltage-controlled switching > 0 Hz + LUT cache)** | **30 / 30** | Emergent in sweeps |
| **M7 (long-distance decoded signal channels)** | **30 / 30** | Emergent in sweeps |
