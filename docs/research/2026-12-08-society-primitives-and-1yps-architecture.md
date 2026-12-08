# Society — Irreducible Primitives & 1-Year-Per-Second Architecture Research

> **Date:** 2026-12-08  
> **Host Machine (Measured):** Apple M5 Pro (`Mac17,9`), 18 CPU cores (6 Super + 12 Performance, 64 KB L1d, 8 MB L2, 128 B cache line), 20-core Metal 4 GPU, 48 GB unified RAM (`51,539,607,552` bytes), Rust `1.99.0`.  
> **Objective:** Untether from `Twelve Humans` → **Society** (`soc-*`, `society-cli`, `society-viewer`), decompose every high-level domain macro/abstraction into the smallest physically and cognitively irreducible primitives, and achieve **≥ 1 simulated year per 1 real second** while preserving exact seed determinism and exact mass/energy conservation.  
> **Methodology:** First-party codebase audit + macOS `sample` CPU profiling + exhaustive multi-pass TypeSafe Jev (`typesafe/jev-1.14-20261014`) judgment & verification + multi-engine web/GitHub/arXiv survey (TinyFish, Keenable, Firecrawl Research Papers) across 15+ awesome lists and their linked primary repositories and papers.

---

## 1. First-Party Empirical Baseline & Codebase Audit

### 1.1 Measured Performance Baseline on Apple M5 Pro

Running the existing release binary (`target/release/twelve-humans-cli benchmark --days 90 --grid-size 64`) on the host M5 Pro:

- **Simulated span:** `90.02` days (`0.25` years, `3,366` ticks, `64 × 64 = 4,096` patches, 12 founders)
- **Wall time:** `6.154 s` → **2.40 sim-years / real-minute** (**~25.0 real seconds / sim-year**, `1,828.1 µs/step`)
- **Gap to 1 simulated year / 1 real second:** **~25× speedup** needed over the current baseline (plus compute headroom for smaller primitives and larger populations).

Exact top-of-stack breakdown from `sample` (`2,999` sampled frames):

| Bucket | Samples | Share | Root Cause in Current Codebase |
| --- | ---: | ---: | --- |
| `bodies_ops` (`th_sim` + `th_objects`) | 587 | 19.6% | AoS object/part traversal, repeated `heat_capacity_j_k()` / `tissue_specific_heat()` / `sync()` |
| `blake3` (full-world hashing) | 517 | 17.2% | Full-world `state_hash()` called daily using portable BLAKE3 (`compress_in_place` = 281, `ChunkState::update` = 115, `Hasher::update` = 113) |
| `world_env_cond` (`th_world` + `exp`) | 403 | 13.4% | Single-threaded `step_environment()` + `exp()` over 4,096 AoS `WorldPatch` structs + per-tick `vec![0.0; n*n]` |
| `memmove` / `memcpy` | 360 | 12.0% | Copying fat AoS structs (`AssemblyInstance`, `WorldPatch`, `HumanAgent`), per-tick `Vec` allocations |
| `BTreeSet` & spatial queries | 332 | 11.1% | `BTreeSet<AssemblyId>` pointer chasing in `held_indices()` (201) and `nearby_assemblies()` (115) |
| `validation_conservation` | 263 | 8.8% | Full-world `check_conservation()` + `is_valid()` + `add_to_inventory()` scans every 60 sim-s |
| `ecology` (`th_ecology`) | 239 | 8.0% | Per-step `quicksort` (102) and spatial scanning over plants/animals |
| `minds` (`th_mind`) | 176 | 5.9% | Only 5.9% of total runtime despite `256` `CausalRule`s per agent |
| `other` | 122 | 4.1% | Scheduling / misc |

**Key Finding:** **49.1%** of current CPU time is pure non-physics overhead (`blake3` + `memmove/memcpy` + `BTreeSet` + full-world conservation/validity scans), and the remaining 50.9% runs mostly single-threaded on **1 of 18 Super/Performance CPU cores** while all **20 Metal 4 GPU cores sit 100% idle**.

### 1.2 Complete Audit of Non-Primitive Leaks (Classified via `jev_classify`)

Every domain-baked shortcut discovered across `crates/th-*` was classified via `jev_classify` (11/14 `auto`, 3 cross-layer `review`):

1. **Baked-in Behavioral & Motor Macros (`motor_primitive_target`, `p = 0.86–0.99`):**
   - `crates/th-mind/src/memory.rs` & `crates/th-sim/src/operators/survival.rs`: `ActionOp::Forage` (auto-smells edible items, walks, picks up, bites, or harvests plants), `Drink`, `Rest`, `Flee` (auto-detects predators/hot objects), `SeekComfort` (runs an oracle heat-loss score over tiles/enclosures/people), `SeekCompany` (scores peers by kinship & reproductive drive), `PlantSeed`, `TendAnimal` (directly increments `habituated_0_1 += 0.05 * docility`).
   - `crates/th-sim/src/operators/social.rs`: `ShareFood` (finds thinnest neighbor, transfers item, hardcodes `trust`/`favors_owed`), `TeachNearby` (directly copies `CausalRule` structs and `LexiconEntry` to everyone within 10 m), `MarkRecord` / `ReadRecord` (literally `bincode::serialize` / `deserialize` a `CausalRule` struct onto `PhysicalMark.payload`).
   - `crates/th-sim/src/operators/mechanical.rs`: 7 specialized crafting verbs (`Strike`, `Grind`, `Bend`, `Cut`, `Bind`, `Spin`, `Press`) containing macro logic (e.g., `Strike` auto-picks up stones or rolls probabilistic animal kills).
2. **Agent-Triggered Physics Verbs (`world_physics_target`, `p = 1.00`):**
   - `operators/{chemical,electromagnetic,thermal}.rs`: `Ferment`, `Refine`, `React`, `Dissolve`, `Conduct`, `Induce`, `Store` (checks a 3-part `[conductor, insulator, conductor]` window to award `voltage_gain_v`), `Switch`, `Radiate`, `Insulate`, `Ventilate`. All of these belong strictly inside passive autonomous world physics, never as agent-callable buttons.
3. **Leaked Mind, Goal & Social Concepts (`cognitive_signal_target`, `p = 1.00`):**
   - `crates/th-mind/src/memory.rs`: `Goal` enum hardcodes `Sharpness`, `Heat`, `Food`, `Water`, `Shelter`, `Voltage`, `Signal`; `OutcomeVec` hardcodes those exact gains.
   - `crates/th-mind/src/language.rs` & `social.rs`: `LexiconEntry` hardcodes 6 affordance slots (`cuts, heats, holds liquid, conducts, hurts, feeds`) and copies structs directly on `hear_word()`; `SocialRelation` hardcodes `trust`, `favors_owed`, `grievance`, `kinship`.
   - `crates/th-sim/src/engine.rs`: `perceived_control_axes` (`[T, P, vent, dT/dt, V_ext, I_uv]`) and `reflex_mouthing()` (`review` split across cognitive/motor/world).
4. **Coarse Substrate & World Shortcuts (`substrate_primitive_target`, `p = 0.94–1.00`):**
   - `crates/th-materials/src/`: 200-row fixed CSV + `nearest_material` linear lookup + 4-slot `MaterialMix` + fixed Thornton oxidation rules.
   - `crates/th-objects/src/`: 10-scalar box `PartGeometry`, explicit `EnclosureMetrics` & `StoragePlacement`, pre-typed `BehaviorCacheKind` (`ContinuousMap`, `LookupTable`, `ChannelModel`).
   - `crates/th-world/src/region.rs`: Single scalar `storm_0_1` random walk for weather; static precomputed `river_next` pointer array with fixed `RIVER_SPEED_M_S` (rivers cannot be dammed or diverted); linear relaxation of `water_foulness_0_1` toward `0.05` (flowing) or `0.6` (standing).
5. **Coarse Biology & Body Shortcuts (`biology_primitive_target`, `p = 1.00`):**
   - `crates/th-ecology/src/`: Fixed 8 plant / 7 animal / 5 germ species; explicit `PlantIndividual.cultivated_by_human: bool`, `AnimalIndividual.habituated_0_1`, and `u8` germ indices.
   - `crates/th-sim/src/{human,body,engine}.rs`: Human body modeled as 3 lumped scalars (`tissue_kg`, `water_kg`, `heat_j`) with fixed `TISSUE` ratios, 4 scalar `InheritedTraits`, and `clothing()` inferred from *held* assemblies instead of body-worn physical cover.
6. **Keep as Read-Only Observer Instrumentation (`observer_only`, `p = 1.00`):**
   - `WorldEnvelopeSample`, `StallDetector`, `FlightRecorder`, and `CapabilityRecords` (observer-only telemetry; never feeds back into agents or physics).

---

## 2. Survey of Awesome Lists, Linked Primary Repos & arXiv Literature

### 2.1 Awesome Lists Mined

1. [`jetnew/awesome-artificial-life`](https://github.com/jetnew/awesome-artificial-life) → `Lenia`, `Evochora`, `SwarmChemistry`, `Grovolve`, `project-origin`, `flockworld`
2. [`jennyzzt/awesome-open-ended`](https://github.com/jennyzzt/awesome-open-ended) → Novelty Search, Chromaria, Minimal Criterion Coevolution, POET, `poet-morphology`, `SwarmEvolve`, `CORAL` (87 arXiv links, 44 GitHub repos)
3. [`felipe-parodi/awesome-active-inference`](https://github.com/felipe-parodi/awesome-active-inference) → Free Energy Principle, Predictive Coding, `RxInfer.jl`, `ForneyLab.jl`, `pymdp`, `BerenMillidge/FEP`
4. [`vovanmozg/awesome-cellular-automata`](https://github.com/vovanmozg/awesome-cellular-automata) → `Hashlife`, `Golly`, `Lenia`, `Lenia3D`, `SmoothLife`, `MECLabTUDA/awesome-nca` (154 GitHub repos)
5. [`MECLabTUDA/awesome-nca`](https://github.com/MECLabTUDA/awesome-nca) → `Growing-Neural-Cellular-Automata`, `GNCA`, `hyperNCA`, `empowered-nca` (24 arXiv papers)
6. [`jslee02/awesome-entity-component-system`](https://github.com/jslee02/awesome-entity-component-system) → `Flecs`, `bitECS`, `StaticEcs`, `Ambient`, archetype/SoA ECS benchmarks (95 GitHub repos)
7. [`NightsWatchGames/awesome-rust-gamedev`](https://github.com/NightsWatchGames/awesome-rust-gamedev) & [`rofrol/awesome-wgpu`](https://github.com/rofrol/awesome-wgpu) → `rapier`, `bevy`, `rust-gpu`, `wgpu` compute engines (123 GitHub repos combined)
8. [`brandonhimpfen/awesome-game-physics`](https://github.com/brandonhimpfen/awesome-game-physics), [`awesome-chemistry`](https://github.com/brandonhimpfen/awesome-chemistry), [`awesome-physics`](https://github.com/brandonhimpfen/awesome-physics), [`awesome-mechanical-engineering`](https://github.com/brandonhimpfen/awesome-mechanical-engineering) → `JoltPhysics`, `PositionBasedDynamics`, `C-IPC`, `fcl`, `OpenFLUME`
9. [`natnew/awesome-simulation-engines-for-social-science`](https://github.com/natnew/awesome-simulation-engines-for-social-science) & [`richardblythman/awesome-multi-agent-systems`](https://github.com/richardblythman/awesome-multi-agent-systems) → 159 arXiv papers on multi-agent social simulation & world models
10. [`sellisd/awesome-complexity`](https://github.com/sellisd/awesome-complexity), [`gbroques/awesome-simulation`](https://github.com/gbroques/awesome-simulation), [`bilgisofttr/awesome-hpc`](https://github.com/bilgisofttr/awesome-hpc)

### 2.2 High-Impact Primary Repositories & Engineering Case Studies

| Source | Core Technique / Primitive | Verified Empirical Metric / Architecture Lesson |
| --- | --- | --- |
| **[Factorio FFF-421](https://factorio.com/blog/post/fff-421)** | Sleep-registration for idle entities; move-intention "limbo" with scheduled arrival tick; multithreaded read-only circuit/combinator evaluation | Idle roboport sleep cut tick time **40×** (`1.0 ms → 0.025 ms`); multithreaded combinators ran **14.9× faster** (`131 s → 8.2 s` on 77k combinators); worker robot sleep-horizons gave **10–25%** total speedup. *(Warning: multithreading tiny electric networks hurt CPU due to memory-bandwidth contention.)* |
| **[Factorio FFF-271](https://factorio.com/blog/post/fff-271)** | Extract fluidboxes out of entities into a dedicated Fluid Manager; partition connected components into separate **contiguous memory islands** updated in parallel | **6.5× speedup** on pipe updates on high-end CPUs (**~3×** on lower-end CPUs) via hardware prefetcher locality + conflict-free island parallelism. |
| **[Factorio FFF-204](https://factorio.com/blog/post/fff-204)** | Explicit cache-line prefetching (`-128 B` to `+384 B`) and analytical modulo state replacing per-tick animation updates | **9–13% speedup** from prefetching alone; proves large simulations are memory-bandwidth bound, not ALU bound. |
| **[`shacklettbp/madrona`](https://github.com/shacklettbp/madrona)** ([SIGGRAPH 2023](https://madrona-engine.github.io/shacklett_siggraph23.pdf)) | GPU-driven batch ECS with static archetypes, task-graph scheduling, XPBD 3D physics, and unified memory | **>1.9M environment steps/sec** on a single GPU for 3D Hide-and-Seek with rigid bodies + ray tracing (**5–33×** over 32-thread CPU). |
| **[`skulitom/primordia`](https://github.com/skulitom/primordia)** | Rust + `wgpu` (WGSL → Metal on macOS) GPU ALife lab; **race-free `u32` fixed-point atomics**; `vec4` shared-memory kernel tiles; exact `wrap_i` torus math | **339 fps** (~2.9 ms/frame) on **~4M Physarum agents**; **859–903 fps** (~1.1 ms) on Particle Life, Lenia, and Reaction-Diffusion (RTX 4090); async GPU reduction reads cost `~0.05 ms`. |
| **[`vyasgiridhar/moleqular`](https://github.com/vyasgiridhar/moleqular)** | Apple Silicon (M4) MD across ARM64 NEON, SME2, and Metal compute with `MTLResourceStorageModeShared` zero-copy buffers | **Metal GPU crosses over CPU OpenMP/SIMD at ~3,000 interacting particles** (`~810 GFLOPS` on 10 GPU cores); `f32` is **2.2× faster** than `f64` in NEON; cluster-pair neighbor lists solve SIMD coherence. |
| **[Apple Silicon Perf Eng](https://performance.jakubjirak.com)** & **[`crafter-agents/kai-gpu`](https://github.com/crafter-agents/kai-gpu)** | Interleaving `G=2` independent `float32x4_t` NEON chains; hybrid CPU+GPU writing disjoint rows into the same `StorageModeShared` buffer; Metal `simdgroup_matrix` | `G=2` NEON interleaving nearly doubles FMA throughput (`0.71 ms → 0.39 ms`); `simdgroup_matrix` achieves **4.09×** over scalar FP32 FMA (`15.31 TFLOPS` on 10 cores → **~30 TFLOPS** scaling on 20-core M5 Pro). |
| **[`CIFASIS/qss-solver`](https://github.com/CIFASIS/qss-solver)** & **[PelePhysics QSS](https://pele-suite.github.io/PelePhysics/QSS.html)** | Quantized State Systems (QSS/LIQSS) — quantize **state** (`ΔQ`) instead of **time** (`Δt`), plus analytically reduced QSS chemistry mechanisms | Calm variables perform **zero** updates; stiff fire/chemistry/circuits advance fast locally without forcing small global timesteps. |
| **[`pyphs/pyphs`](https://github.com/pyphs/pyphs)** | Multi-physical Port-Hamiltonian Systems (PHS) netlists decomposing any network into Storage + Dissipation + Conservative Interconnection | Energy conservation and nonlinear passivity guaranteed by skew-symmetric interconnection structure across mechanical, thermal, hydraulic, and electrical domains. |
| **[`SanderMertens/flecs`](https://github.com/SanderMertens/flecs)** | Cache-friendly archetype/SoA ECS with native Entity Relationships (`(ChildOf, parent)`, `(HeldBy, agent)`, `(BondedTo, part)`) | Processes millions of entities/frame in contiguous SIMD-friendly tables without `BTreeSet` pointer chasing. |
| **[`davidrmiller/biosim4`](https://github.com/davidrmiller/biosim4)** & **[`evochora/evochora`](https://github.com/evochora/evochora)** | `biosim4`: ultra-compact integer-gene sensorimotor neural networks on a 16-bit indexed grid. `evochora`: strict cross-OS determinism + sparse recording over billions of ticks with tick-by-tick re-simulation | Demonstrates nanosecond-scale minimal-primitive embodied agents (`biosim4`) and sparse checkpointing (`evochora`) so long runs never pay full-state serialization/hashing cost per tick. |
| **[`Calandiel/SongsOfFOSS`](https://github.com/Calandiel/SongsOfFOSS)** & **[`weigert/SimpleTectonics`](https://github.com/weigert/SimpleTectonics)** | Clustered-convection plate tectonics, orogeny, watertables, soil organics, dynamic snow/glaciers, sediment/mineral genesis | Architectural blueprint for geological/hydrological world generation before human drop. |
| **[`PufferAI/PufferLib`](https://github.com/PufferAI/PufferLib)** & **[`Genesis-Embodied-AI/Genesis`](https://github.com/Genesis-Embodied-AI/Genesis)** | Vectorized C/Rust-speed multi-agent stepping (`PufferLib`) and unified multi-physics GPU compilation (`Genesis`/`Quadrants`) | Proves tightly packed SoA observation/action buffers avoid Python/allocation bottlenecks and enable millions of agent steps/sec. |

### 2.3 Key arXiv Papers & Theoretical Foundations

1. **Quantized State Systems (`arXiv:2512.17855` — Bergonzi, Fernández, Kofman, 2025):** *On General Linearly Implicit Quantized State System Methods* — generalizes LIQSS with unconditional stability, global error bounds, and event-driven execution for stiff coupled ODEs (chemistry, heat, circuits, physiology).
2. **Exergetic Port-Hamiltonian Systems & Modular Biomolecular Bond Graphs** (Lohmayer et al.; Gawthrop & Crampin — *Modular Dynamic Biomolecular Modelling with Bond Graphs*; *Exergetic Port-Hamiltonian Systems: Navier-Stokes-Fourier Fluid*): Unifies mechanics, fluids, heat, electromagnetism, and **stoichiometric/thermodynamic chemical reactions** under a single energy-conserving effort/flow primitive.
3. **Mass-Conserving Cellular Automata (`arXiv:2507.12306` — Papadopoulos & Guichard, 2025; `arXiv:2212.07906` — Plantec et al., Flow-Lenia):** *MaCE: General Mass Conserving Dynamics for Cellular Automata* and *Flow-Lenia* — exact local mass conservation for continuous spatial transport fields (atmosphere, hydrology, diffusion, microbial/nutrient spread).
4. **Continuous Homeostatic RL (`arXiv:2109.06580` — Laurençon et al., 2021) + Active Inference (`awesome-active-inference`):** Unifies survival (minimizing deviation from physiological set-points) and open-ended curiosity (minimizing epistemic uncertainty) into a single Expected Free Energy objective — eliminating hardcoded `Goal::Voltage` / `Goal::Shelter` enums.
5. **Decentralized Collective Predictive Coding (`arXiv:2504.03353` — Nomura, Aoki, Taniguchi, Horii, 2025/2026; `PMC11300318` — Taniguchi, 2024):** *Decentralized Collective World Model for Emergent Communication and Coordination* — proves shared symbols and coordinated group behavior emerge purely from individual sensorimotor world models + bidirectional physical message exchange + contrastive alignment, completely eliminating telepathic `TeachNearby` rule-copying and `bincode` `PhysicalMark`s.
6. **Grounded Emergent Communication (`arXiv:1703.04908` — Mordatch & Abbeel; `arXiv:2010.15896` — Bullard et al.):** Confirms embodied multi-agent populations evolve compositional grounded signals when physical coordination lowers homeostatic/task cost.

---

## 3. Jev-Converged Target Architecture (Smallest Primitives × ≥ 1 Year/Second)

Through 3 iterative passes of TypeSafe Jev (`jev_classify`, `jev_rerank`, `jev_decide`, `jev_noul`, `jev_verify` on `typesafe/jev-1.14-20261014`), the design converged on **four interlocking pillars**:

### Pillar A — Execution & 1-Year-Per-Second Substrate (`jev_decide`: `hybrid_cpu_qss_metal4_gpu`, `p = 0.93`, confidence `0.92`; `cpu_neon_first_pluggable_gpu`, `p = 0.90`, confidence `0.88`)

- **Why 1 sim-year/sec is mathematically achievable on M5 Pro:**
  - `1 sim-year = 31,536,000 sim-s`. Sub-second lockstep ticking (`31.5M` ticks/s → `31 ns/tick`) was **rejected** (`jev_noul p = 0.05` & `p = 0.85` on necessity of QSS/sleep horizons).
  - Instead, combining **LIQSS state-quantized stepping** + **Factorio FFF-421 analytical arrival/sleep horizons** compresses calm regions, cold objects, and steady-trajectory/sleeping agents to **O(0) cost per tick**, yielding `~5,000–15,000` active event steps per simulated year.
  - At `10,000` event steps/year, the wall budget is **`100 µs/step` = `1,800 core-µs/step`** across the M5 Pro's 18 Super/Performance cores — a **>18× core-time multiplier** on top of eliminating the **49.1% infrastructure waste** measured in our profile.
- **Concrete Architecture:**
  1. **Flat SoA / Archetype ECS** (`soc-core` / `soc-sim`): Contiguous cache-aligned (`128 B`) `f32`/`i64` arrays with dense generational slot handles; zero `BTreeSet`s, zero per-tick `Vec` allocations.
  2. **Connected Island Partitioning (Factorio FFF-271):** Thermal contact clusters, fluid networks, mechanical assemblies, and electrical MNA circuits are partitioned into contiguous per-island memory blocks and stepped in parallel across all 18 cores.
  3. **Exact Conservation Without Full-World Scans (`i128` Delta Ledgers):** Jev Pass 2 flagged an `i64` overflow trap (`i64::MAX = 9.22 × 10^18`, exceeded by planetary microjoules `~10^24`). Authoritative conservation uses **`i128` fixed-point delta ledgers** (milligrams & millijoules, range `1.7 × 10^38`) updated in `O(1)` per transfer/reaction, with full conservation audit run on-demand / in tests rather than every 60 sim-s.
  4. **Incremental Dirty-Chunk Merkle/XOR Hashing:** Eliminates the **17.2% (`517/2,999` samples)** full-world BLAKE3 overhead by hashing only dirty chunks/islands on demand (full canonical hash on save/audit/checkpoint).
  5. **Pluggable Compute Backend (CPU NEON/SME2 First + `wgpu`/Metal 4 Above Crossover):** Per `moleqular`'s `~3,000`-entity crossover, small active counts (`12–64` humans, `64×64` grids) run on CPU ARM64 NEON (`G=2` interleaved `float32x4_t`) + 18-core Rayon with zero GPU dispatch latency; large grids (`128×128+`) and huge populations (`>3,000` active entities) automatically offload dense continuum/field & batched mind passes to the 20-core Metal 4 GPU over unified memory (`StorageModeShared` / `wgpu`).

### Pillar B — Smallest Physical, Chemical & Spatial Substrate (`jev_decide`: `hybrid_mace_fields_plus_ephs_graph`, `p = 0.85`, confidence `0.83`)

1. **Conserved Continuum Fields (`MaCE` / Shallow-Water / Pressure-Moisture):**
   - Replaces static `river_next` pointers, scalar `storm_0_1`, and `water_foulness_0_1` linear decay.
   - Multi-layer terrain/strata (bedrock, aquifers, ore veins, soil, surface water, atmosphere) stepped with exact mass/energy-conserving flux exchanges (dams, canals, floods, erosion, wind/pressure fronts, and smoke/pollutant advection all emerge).
2. **Elemental & Pre-Reduced Thermodynamic Chemistry (Replaces 200-Row CSV & `nearest_material`):**
   - `~20–24` conserved elemental/basis species (`C, H, O, N, Si, Fe, Cu, Sn, Zn, Al, Pb, S, P, Ca, Na, Cl, K, Li, Au/Ag, Noble/Inert` + organic polymer/lipid/carbohydrate/protein bond classes) plus continuous phase, enthalpy, crystallinity, work-hardening, and dopant state.
   - Offline Gibbs free-energy / PelePhysics-style QSS reduction generates fast lookup manifolds for phase transitions, combustion, pyrolysis, reduction/smelting, alloying, dissolution, corrosion, and electrochemistry — delivering true elemental chemistry without online convex-solver overhead.
3. **Exergetic Port-Hamiltonian / Bond-Graph Sparse Body & Network Graph (Replaces 10-Scalar Boxes, `EnclosureMetrics`, `BehaviorCacheKind`, and Domain Verbs):**
   - Every discrete object is a composable graph of 3D convex/cavity solid primitives connected by load-bearing/conductive/thermal joints.
   - **One unified port-Hamiltonian exchange law** governs thermal conduction/radiation, mechanical stress/fracture/leverage, fluid containment/flow, chemical contact reactions, and sparse Modified Nodal Analysis (MNA) electrical/EM islands.
   - Enclosures (shelters, kilns, vessels, pipes, clothing) emerge from 3D cavity/flood-fill geometry and contact coverage — zero `EnclosureMetrics` or `StoragePlacement` hacks.
   - **Zero agent-triggered physics verbs:** `Ferment`, `Refine`, `React`, `Dissolve`, `Conduct`, `Induce`, `Store`, `Switch`, `Radiate`, `Insulate`, `Ventilate` are deleted from agent actions; physics happens whenever matter is brought together in space.

### Pillar C — Minimal Biological & Anatomical Primitives

- **Continuous Heritable Genomes (Eliminates Fixed 8/7/5 Species & Flags):**
  - Plants, animals, and microbes are instances of continuous heritable trait vectors (metabolic pathway, tissue composition, seed/offspring dispersal, thermal/moisture niche, sensory/reflex parameters, pathogen surface-epitope hash).
  - Eliminates `PlantIndividual.cultivated_by_human: bool`, `AnimalIndividual.habituated_0_1`, and `u8` germ IDs — farming, crop yield evolution, animal domestication, and adaptive immunity emerge purely from selective survival, spatial disturbance, habituation in animal neural reflexes, and epitope matching.
- **8-Compartment Functional Human Anatomy (Eliminates 3-Scalar Bodies & `clothing()` Hack):**
  - Compartments: `Head/Senses`, `Torso/Core Organs`, `Gut`, `Circulatory/Immune`, `Left Manipulator`, `Right Manipulator`, `Locomotion (Legs)`, and `Skin/Surface Zones` (which accept physically attached wraps/garments via `AttachToBody`, eliminating the `clothing()`-from-held-items hack).
  - Macronutrients, micronutrients/toxins, blood oxygen, hydration, tissue wounds, infections, and thermal zones replace the 3-scalar body.

### Pillar D — Pure Embodied Motor Primitives & Two-Timescale Homeostatic Mind (`jev_decide`: `two_timescale_homeostatic_ai_cpc`, `p = 0.99`, confidence `0.99`)

1. **10 Irreducible Embodied Motor Primitives (Replaces All 34 `ActionOp` Verbs):**
   - `(1) Locomote` (velocity/direction vector)
   - `(2) Orient/Attend` (gaze/sensory focus)
   - `(3) Grasp/Release` (manipulator contact grip)
   - `(4) ApplyImpulse` (strike, throw, push — force vector + duration)
   - `(5) ApplySustainedForce` (press, bend, abrade, rub, twist/spin)
   - `(6) TransferMatter` (pour, scoop, drop, place-in-contact)
   - `(7) AttachToBody/Detach` (wear, strap, carry on body zones)
   - `(8) Ingest/Exhale` (bite, sip, spit, blow air)
   - `(9) EmitAcoustic` (continuous/vector vocal & gesture signal in the physical medium)
   - `(10) AlterSurface` (mechanical groove/indent or pigment deposit on a solid surface — raw physical pattern, never `bincode::serialize`)
   - *Completely deleted:* `Forage`, `Drink`, `Rest`, `Flee`, `SeekComfort`, `SeekCompany`, `PlantSeed`, `TendAnimal`, `ShareFood`, `TeachNearby`, `MarkRecord`, `ReadRecord`, `BundledSkill`, and all 21 domain physics verbs.
2. **Two-Timescale Homeostatic Active-Inference + CPC Mind (Replaces `Goal::Voltage`, `OutcomeVec`, Telepathic `TeachNearby`):**
   - **Fast Layer (Sub-microsecond NEON SIMD):** Compact evolved + Hebbian sensorimotor reflex/habit network driving continuous locomotion, balance, recoiling from pain/heat, grasping, and rehearsed motor habits with Factorio-style analytical sleep horizons.
   - **Slow Layer (Event-Driven, Wakes Only on Prediction Error / Homeostatic Deficit / Social Signal):** Compact latent predictive world model (`16–32` dims) minimizing **Expected Free Energy** (homeostatic physiological error + epistemic information gain) + **Decentralized Collective Predictive Coding (CPC)** for aligning acoustic/visual/surface-mark signals across individuals without struct copying.
3. **Separated Verification (`jev_noul` `auto`, `p = 0.82`):**
   - **Suite 1 — Primitive Physics Lab:** Deterministic headless tests proving fire, pottery, smelting, alloys, optics, batteries, transistors, dams, and radio signals work purely from world physics + motor primitives.
   - **Suite 2 — Emergent Civilization Sweeps:** Multi-seed, multi-century sweeps measuring how far zero-knowledge minds progress via the cultural ratchet.

---

## 4. Verification Summary (`jev_verify`)

All 8 quantitative benchmark & literature claims in Section 1–2 were audited with `jev_verify` (`typesafe/jev-1.14-20261014`): **8/8 verified, 0 contradicted, 0 unsupported**. One claim (`claim1`, initially attributing all `509` `blake3` samples to `portable`) was flagged `review` by Jev and immediately corrected by recomputing exact totals from `/tmp/th_sample.txt` (`517/2,999 = 17.2%` across all `blake3` symbols, of which `281` are `blake3::portable::compress_in_place`).

---

## 5. Apple Neural Engine (ANE) vs. M5 GPU Neural Accelerators (`NAX`) & CPU `I8MM`

Following up on whether the Apple Neural Engine can accelerate agent minds or spatial stencils on the host **Apple M5 Pro**, we surveyed 2026 M5-series empirical studies ([`arXiv:2611.19101`](https://arxiv.org/html/2611.19101v1), [`arXiv:2606.17090` ANEForge](https://arxiv.org/pdf/2606.17090), [`arXiv:2603.06728` Orion](https://arxiv.org/html/2603.06728), [Energizer](https://energizer-ml.github.io/energizer), [`Samuel-Tucker/m5-max-128gb-physics`](https://github.com/Samuel-Tucker/m5-max-128gb-physics), [`petejm/apple-silicon-embed-bench`](https://github.com/petejm/apple-silicon-embed-bench)) and verified host ISA capabilities via `sysctl` (`FEAT_I8MM = 1`, `FEAT_DotProd = 1`, `FEAT_BF16 = 1`).

| Engine on M5 Pro | Dispatch Floor | Peak Compute | Activation BW | Precision & Determinism | Online Mutable Weights? |
| --- | --- | --- | --- | --- | --- |
| **Standalone ANE (`h17s` / Core ML)** | **`70–143 µs`** (`~195 µs` sustained loop) | `10.19 TFLOP/s` GEMM (`18.77 TFLOP/s` conv) | `22–24 GB/s` (steals `22.4%` GPU DRAM BW when streaming) | **FP16 only** (`0/288` FP32 configs planned on ANE); `1e-3` to `2.7e-2` rel. L2 error; non-bit-deterministic | **No** — weights compiled into static MIL blob; updates cost **`260–320 ms`** recompilation |
| **20-Core Metal 4 GPU + Built-In Neural Accelerators (`NAX`)** | **`0.97–1.52 µs`** (`~100×` faster than ANE) | **`30.86 TFLOP/s`** FP16 GEMM (`~44 TOPS` `INT8×INT8`) | **`~230 GB/s`** (`~10×` ANE) | **FP32** + **bit-exact `int8 × int8 → int32`** hardware matrix accumulation (`max_abs_diff = 0.000e+00`) | **Yes** — zero-copy mutable unified-memory weights (`0 ms` recompilation) |
| **18-Core CPU (`NEON` + `FEAT_I8MM` + `DotProd`)** | **`0 µs`** (in-process L1/L2) | `~6.4 TOPS` matrix / wide NEON SIMD | L2-pinned (`8 MB`) retains `~100%` GPU DRAM BW | **100% bit-exact** IEEE-754 `f32`/`f64` & `int8 → int32` | **Yes** — in-place SoA mutation |

**Jev Decision (`jev_decide p = 1.00`, confidence `1.00`; 4/4 claims `jev_verify` `auto`):**
1. **Exclude the standalone ANE from the deterministic simulation loop:** Its `70–195 µs` per-call dispatch floor exceeds the entire `100 µs/step` budget for `1 sim-year/sec`, its FP16-only execution breaks `state_hash` determinism (`INV-04`), and its `260–320 ms` weight-recompilation penalty breaks online per-agent Hebbian / Active-Inference learning. Reserve standalone ANE strictly for optional, non-causal observer-side analytics (e.g., offline history clustering) that never touch simulation state.
2. **Use M5's *GPU* Neural Accelerators & CPU `I8MM` instead:** On M5 silicon, neural acceleration lives inside the **20 Metal 4 GPU cores** (`0.97–1.52 µs` dispatch, `3×` ANE GEMM throughput, `10×` activation bandwidth, mutable unified-memory weights, and bit-exact `int8 → int32` accumulation), paired with zero-dispatch CPU `NEON` / `I8MM` below the `~3,000`-entity crossover.

---

## 6. High-Detail Multi-Scale 2D Visual Architecture (Replacing Single-Dot Pixel Grids)

Inspecting the current viewer renderer (`2`–`3` px `draw_dot` circles on flat single-RGB squares) explains why emergent physical, anatomical, and structural state is currently invisible on screen. Keeping `society-viewer` **strictly 2D** while maximizing observer legibility across `1..=500` humans requires a **Semantic Multi-Scale 2D Cartographic & Articulated Vector/Procedural Canvas** (inspired by RimWorld / Dwarf Fortress / Songs of the Eons / Factorio semantic zoom):

1. **Macro / Regional Cartographic Zoom (Whole World & Setup Preview):**
   - Continuous hillshaded relief lighting + elevation contour isolines, geological outcrop textures, dynamic tapered river channels with animated flow chevrons/foam proportional to discharge (`m³/s`), shoreline surf/tide lines, biome canopy density clusters, wind streamlines, storm/rain fronts, and territory/settlement footprints.
2. **Meso / Settlement & Landscape Zoom:**
   - Individual trees/crops rendered by procedural phenotype (height, trunk girth, foliage/fruit yield, frost/drought stress, root disturbance), fauna silhouettes scaled by body mass/posture/gait, multi-part built structures with **automatic roof cutaway** revealing wall thickness, doorway openings, thermal glow gradients, smoke plumes, fluid pipes/channels, storage piles, and electrical/mechanical linkages.
3. **Micro / Close-Up Embodied & Mechanical Zoom:**
   - **Articulated 2D human figures** (top-down/oblique 2D procedural vector rigs, never dots): distinct head (facing/gaze cone), torso (stature/body-mass build), left/right arms & hands (visibly grasping tools/vessels and animating active motor primitives like striking, rubbing, pouring, carrying), legs/stride, **layered worn garments/wraps** on skin zones, visible bandages/wounds/shivering/sweating cues, **expanding concentric acoustic wave rings** carrying phonetic tokens when vocalizing, and crisp surface-mark glyphs on inscribed tablets/stones.
   - **2D Assembly & Anatomy Schematics in Inspector:** Interactive 2D exploded part-and-joint blueprint diagrams (showing dimensions, sharp edge bevels, cavities, fluid levels, temperature glow, stress/fatigue bars, and MNA current flow arrows) plus an 8-compartment 2D anatomical body diagram per human.
