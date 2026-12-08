# Glossary — Society

Canonical vocabulary used across the engine, viewer, CLI, and documentation. Every term below has one exact sense.

- **AssemblyInstance**: One or more `PhysicalPart`s joined by `PhysicalJoint`s. Every tool, vessel, shelter, kiln, machine, and circuit is an `AssemblyInstance`.
- **BehaviorCache**: A solver-internal input-to-output memoization attached to a stable `AssemblyInstance` and invalidated immediately on physical disturbance.
- **CadenceTier**: A state-driven simulation step interval (`Fast`, `Thinking`, `Body`, `Macro`). Chosen strictly from world state, never from the wall clock.
- **CoarsePlanet**: A 64×32 planetary grid encoding elevation, mean temperature, humidity, and mineral provinces for world setup previews and regional boundary conditions.
- **FineRegion**: An active `N × N` grid of `WorldPatch`es simulated at full detail around living humans, paired with a `CoarsePlanet`.
- **FlightRecorder**: A fixed 4,096-event ring buffer capturing physical firsts, births, deaths, vocalizations, assembly failures, invariant warnings, and stall detections.
- **FoundingBandConfig**: A founding human group entry inside `ScenarioConfig` specifying band name, population count, sex distribution, age profile, genetic trait variance, starting kit, and map drop zone.
- **ObserverCommand**: A command sent from the `society-viewer` UI thread to `SimController` (`SetPaused`, `SetSpeed`, `StepOnce`, `RunDays`, `Save`, `Load`, `ForkCuriosity`, `SetAutoPause`, `Shutdown`, plus sandbox-only testbench commands rejected in `CanonicalObserver` mode).
- **ObsVec**: A masked sensory observation vector exposing only noisy physical channels (never material IDs or developer names).
- **PhysicalMark**: A lasting surface modification (`Incised`, `Pigment`, or `MagneticOrSolidState`) recorded on an `AssemblyInstance`.
- **PhysicalPart**: A single solid or fluid physical body with geometry, material composition, mass, temperature, processing state, and condition state.
- **PlanetPhysicsConfig**: Planetary and atmospheric parameters inside `ScenarioConfig` (gravity, day length, year length, axial tilt, solar constant, surface pressure, O₂/CO₂ mass fractions, tectonic activity, mineral richness).
- **RunMode**: Explicit distinction between `CanonicalObserver` (strictly zero-intervention) and `PhysicsSandbox` (watermarked non-canonical testbench persisted in `SaveHeader` and telemetry).
- **SaveFile**: A versioned binary snapshot (`SaveHeader` v3 with `RunMode` + full `Simulation` state + canonical BLAKE3 `state_hash`) supporting exact replay and labeled "What-If" forks.
- **ScenarioConfig**: A versioned TOML configuration (`schema_version = 2`, `deny_unknown_fields`) defining seed, `RunMode`, climate, founding bands (`1..=500+`), `PlanetPhysicsConfig`, `EcologyDialConfig`, `HazardConfig`, grid size, and universal `SimulationConstants`.
- **SetupDraft**: The mutable World Setup Screen configuration state in `soc-viewer` paired with a live `< 30 ms` `WorldPreviewData` map before simulation tick 0.
- **SimController**: The background-thread simulation owner in `soc-viewer` that executes `ObserverCommand`s and publishes immutable `Arc<Simulation>` `SnapshotFrame`s.
- **StallDetector**: A log-scale frontier velocity tracker over `WorldEnvelopeSample` history that diagnoses stalled runs into named `StallSignature` causes.
- **SummarizedSettlement**: A group of people and their goods stepped at a coarse cadence with the same conserving body laws as the full simulation. Created by `Simulation::summarize_group` and undone by `expand_settlement`; people, goods, mass, energy, and learned state are conserved across both moves.
- **WorldEnvelopeSample**: A daily telemetry snapshot across all 6 capability axes (People, Survival & Free Time, Heat & Chemistry, Mechanics & Precision, Electricity & Light, Knowledge & Language).
- **WorldPatch**: One tile of terrain, water, and atmosphere tracking air columns, ground strata, sunlight, tide, active fire, forced airflow, and enclosure insulation.
- **WorldPreviewData**: A fast procedural snapshot of `CoarsePlanet` and `FineRegion` generated in `< 30 ms` for the interactive World Setup Screen map.
