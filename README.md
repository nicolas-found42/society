# Twelve Humans — Deep Emergent Civilization Simulator

> Drop 12 adult humans with zero knowledge into a world as deep as ours, never intervene, and see how far they get on the road from bare hands to the internet.

**Documentation:** https://nicolas-found42.github.io/society/

Built in Rust for Apple silicon following the specifications in [`docs/plan/`](docs/plan/PRD.md).

## Core Architecture

[Explore the eight system architecture diagrams](docs/architecture/README.md) for the master tick, physical stores, agent learning, settlements, replay and crate dependencies.

Strict Model-View separation across 9 workspace crates:

- `th-core` — Isolated SplitMix64 PRNG streams, strict IEEE-754 `f64`/`f32` total ordering, canonical BLAKE3 state hashing, versioned TOML scenario schema (`deny_unknown_fields`), variable time-stepping tiers.
- `th-materials` — All 200 materials from `docs/plan/materials_basis_v1.csv` with 13 continuous properties, raw/made classification, condition rates, `MaterialMix` blending, and first-principles Rx rules (battery, etching/refining, diode junction, NbTi superconductor).
- `th-objects` — `PartGeometry`, `PhysicalPart` (with moisture/temp_history/microbe_load/chem_change), `PhysicalJoint`, `AssemblyInstance`, tool-use physics (cut pressure, crush waste, control cost, brittle conchoidal fracture, grinding, enclosures), `BehaviorCache` (continuous map, lookup table, channel model), and `PhysicalMark` records.
- `th-world` — Deterministic sky/seasons/tides, conservative air/heat/weather/fire/water simulation, coarse 64×32 planet + fine 2D+5-layer region, and unified condition & decay law.
- `th-ecology` — 8 plant species, 7 animal species, and 5 germ species with heritable traits, mutation, seasonal frost die-back, emergent cultivation, and multi-generation habituation/taming.
- `th-mind` — Masked 10-channel `ObsVec` (6 bare + 4 hidden channels starting at 0.0), 256-slot `CausalRule` memory, 64-trial ring, survival-gated curiosity ($W = W_{\max}\cdot\text{surplus}^2$), learning-progress sweeps, surprise rule-splitting, backward chaining, skill bundling, emergent non-English `Lexicon`, and 64-slot `SocialMemory`.
- `th-sim` — Strict 7-stage Master Tick DAG, human bodies & immunity, 21 physical operators, parallel deterministic thinking (Rayon per-index buffers merged in ID order), `SummarizedSettlement`s, INV-01..07 watchdogs, 4,096-event `FlightRecorder`, `WorldEnvelopeSample` telemetry, `StallDetector`, and versioned save/load/fork.
- `th-cli` (`twelve-humans-cli`) — Headless runner (`run`, `sweep`, `determinism-audit`, `fuzz-tools`, `fork-replay`, `benchmark`, `validate-materials`).
- `th-viewer` (`twelve-humans-viewer`) — Zero-intervention 2D multi-layer desktop observer (`eframe`/`egui`) with 9 data overlays, Person/Object/Patch inspectors, Cause Tracer, "How far did they get" report, and offscreen PNG rendering.

## Quick Start

```bash
# Build & test everything (warnings denied)
cargo test --workspace
cargo clippy --workspace --all-targets
cargo build --release --workspace

# Validate 200-material table, determinism (INV-04), and tool fuzzer (INV-06)
./target/release/twelve-humans-cli validate-materials
./target/release/twelve-humans-cli determinism-audit --seed 42 --steps 200 --threads 8
./target/release/twelve-humans-cli fuzz-tools --trials 5000 --seed 2026

# Run a scenario or 30-seed long-horizon sweep
./target/release/twelve-humans-cli run --scenario scenarios/default_mild_bare_hands.toml --days 365
./target/release/twelve-humans-cli sweep --seeds 30 --days 8030 --grid-size 32 --require-v1

# Launch the 2D observer viewer (or render offscreen PNG)
./target/release/twelve-humans-viewer --scenario scenarios/default_mild_bare_hands.toml
./target/release/twelve-humans-viewer --seed 42 --render-offscreen preview.png --offscreen-days 15
```

See [`docs/ADRs.md`](docs/ADRs.md) for resolved design decisions (OQ-01..OQ-19) and [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md) for measured M5 Pro performance and milestone verification status.
