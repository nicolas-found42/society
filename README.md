# Society — First-Principles Emergent World & Civilization Simulator

> Drop 1 to 500+ zero-knowledge humans across configurable founding bands into a deterministic, conserving physical world, never intervene in Canonical Observer mode, and watch technology, culture, and society emerge from primitives.

**Documentation:** https://nicolas-found42.github.io/society/

Built in Rust 2024 for Apple Silicon (`unsafe_code = "deny"`, all compiler and Clippy warnings denied).

## Core Architecture

[Explore the system architecture diagrams](docs/architecture/README.md) for the master tick, physical stores, agent learning, settlements, replay, and crate dependencies.

Strict Model-View separation across 9 workspace crates:

- `soc-core` — Isolated SplitMix64 PRNG streams, strict IEEE-754 `f64`/`f32` total ordering, canonical BLAKE3 state hashing, versioned `ScenarioConfig` v2 TOML schema (`deny_unknown_fields`, multi-band `1..=500+` founders, planetary physics/ecology/hazard dials, `CanonicalObserver` vs. `PhysicsSandbox`), structured observability (`$SOC_LOG_DIR`), and variable time-stepping tiers.
- `soc-matter` — Continuous matter properties, raw/made classification, condition rates, and thermodynamic/chemical interaction laws.
- `soc-objects` — Composable `PhysicalPart` geometry, `PhysicalJoint`s, `AssemblyInstance`s, tool-use mechanics, enclosures, behavior caches, and surface marks.
- `soc-world` — Deterministic planetary sky/seasons/tides (`compute_sky_with_planet`), `CoarsePlanet` (64×32), `FineRegion` (`WorldPatch` grid), `< 30 ms` `WorldPreviewData` generator, and unified condition/decay laws.
- `soc-biology` — Heritable flora, fauna, and microbial ecology with mutation, seasonal frost die-back, and multi-generational adaptation.
- `soc-mind` — Masked sensory perception (`ObsVec`), bounded numeric cognition, survival-gated curiosity, emergent non-English speech tokens, and social memory.
- `soc-sim` — Strict 7-stage Master Tick DAG, multi-band human spawning, human physiology & immunity, parallel deterministic execution, `SummarizedSettlement`s, `INV-01`..`INV-07` watchdogs, `FlightRecorder`, `WorldEnvelopeSample` telemetry, `StallDetector`, and `SaveFile` v3 checkpoints/forks.
- `soc-cli` (`society-cli`) — Headless runner (`run`, `sweep`, `determinism-audit`, `fuzz-tools`, `fork-replay`, `benchmark`, `validate-materials`, `query-evidence`).
- `soc-viewer` (`society-viewer`) — Interactive **World Setup Screen** (`1..=500` founders, `1..N` bands, clickable `< 30 ms` live 2D preview map, planetary/ecology/hazard dials, Canonical Observer vs. watermarked Physics Sandbox mode) plus multi-layer 2D observer (`eframe`/`egui`) and deterministic offscreen PNG rendering.

## Quick Start

```bash
# Build & test everything (warnings denied)
cargo test --release --workspace
cargo clippy --workspace --all-targets
cargo build --release --workspace

# Run core verification gates
./target/release/society-cli validate-materials
./target/release/society-cli determinism-audit --seed 42 --steps 200 --threads 8
./target/release/society-cli fuzz-tools --trials 5000 --seed 2026

# Run a scenario, preset, or multi-seed sweep
./target/release/society-cli run --scenario scenarios/default_mild_bare_hands.toml --days 365
./target/release/society-cli run --preset two_bands --seed 42 --days 365
./target/release/society-cli sweep --seeds 30 --days 8030 --grid-size 32 --require-v1

# Launch the interactive World Setup Screen (or jump directly into a scenario / offscreen PNG)
./target/release/society-viewer
./target/release/society-viewer --scenario scenarios/two_bands.toml
./target/release/society-viewer --seed 42 --render-setup-preview setup_preview.png
./target/release/society-viewer --seed 42 --render-offscreen frame.png --offscreen-days 15
```

See [`docs/ADRs.md`](docs/ADRs.md) for resolved architecture decisions, [`GLOSSARY.md`](GLOSSARY.md) for canonical vocabulary, and [`docs/DEBUG_RUNBOOK.md`](docs/DEBUG_RUNBOOK.md) for structured evidence diagnostics.
