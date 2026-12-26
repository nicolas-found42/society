# Glossary — Society

Canonical vocabulary used across the engine, viewer, CLI, and documentation. Every term below has one exact sense.

- **AirSample**: A cube of air 14 to 35 nm wide with one simulated molecule of nitrogen, oxygen, carbon dioxide or water for each real one. Molecules fly, collide in pairs and bounce off skin.
- **AssemblyInstance**: One or more `PhysicalPart`s joined by `PhysicalJoint`s. Every tool, vessel, shelter, kiln, machine, and circuit is an `AssemblyInstance`.
- **BehaviorCache**: A solver-internal input-to-output memoization attached to a stable `AssemblyInstance` and invalidated immediately on physical disturbance.
- **CadenceTier**: A state-driven simulation step interval (`Fast`, `Thinking`, `Body`, `Macro`). Chosen strictly from world state, never from the wall clock.
- **CoarsePlanet**: A 64×32 planetary grid encoding elevation, mean temperature, humidity, and mineral provinces for world setup previews and regional boundary conditions.
- **CpcCodec**: Per-agent Decentralized Collective Predictive Coding encoder/decoder aligning private acoustic formant vectors (`EmitAcoustic`) and visual `16×16` glyph decoders (`AlterSurface`) with latent world-model states strictly through local contrastive updates (never copying internal structs).
- **FastHabitNet**: Sub-microsecond per-agent quantized sensorimotor reflex network (`int8 × int8 -> int32` exact integer dot products + `i16` Hebbian eligibility traces) executing continuous `MotorPrimitive`s and compiled multi-step `MotorHabit`s.
- **FineRegion**: An active `N × N` grid of 6-strata `WorldPatch`es (`Bedrock`, `DeepVeinAndAquifer`, `Subsoil`, `Topsoil`, `SurfaceWaterAndSnow`, `AirColumn`) simulated at full detail around living humans, paired with a `CoarsePlanet`.
- **FlightRecorder**: A fixed 4,096-event ring buffer capturing physical firsts, births, deaths, vocalizations, assembly failures, invariant warnings, and stall detections.
- **FoundingBandConfig**: A founding human group entry inside `ScenarioConfig` specifying band name, population count, sex distribution, age profile, genetic trait variance, starting kit, and map drop zone.
- **HumanAnatomy**: 8-compartment functional human body (`HeadSenses`, `TorsoOrgans`, `Gut`, `CirculatoryImmune`, `LeftManipulator`, `RightManipulator`, `LegsLocomotion`, and 5 `SkinZones`) with conserved tissue pools, localized trauma scaling, wearable garment protection, and 32-bit adaptive epitope immunity.
- **Interoception**: Raw 8-channel physiological drive error vector (`energy_deficit`, `hydration_deficit`, `thermal_cold_error`, `thermal_heat_error`, `nociceptive_pain`, `fatigue`, `oxygen_stress`, `social_affiliation_drive`) driving Homeostatic Active Inference.
- **LatentWorldModel**: Event-driven Active-Inference transition predictor `P(z_{t+1}, intero_{t+1} | z_t, motor_t)` minimizing Expected Free Energy (pragmatic homeostatic restoration + epistemic information gain) under strict `INV-05` sensory masking.
- **MotorPrimitive**: One of the 10 irreducible embodied actuator commands (`Locomote`, `Orient`, `GraspRelease`, `ApplyImpulse`, `ApplySustainedForce`, `TransferMatter`, `AttachDetachBody`, `IngestExhale`, `EmitAcoustic`, `AlterSurface`).
- **ObserverCommand**: A command sent from the `society-viewer` UI thread to `SimController` (`SetPaused`, `SetSpeed`, `StepOnce`, `RunDays`, `Save`, `Load`, `ForkCuriosity`, `SetAutoPause`, `Shutdown`, plus sandbox-only testbench commands rejected in `CanonicalObserver` mode).
- **ObsVec**: A masked sensory observation vector exposing only noisy physical channels (never material IDs or developer names).
- **PhysicalPart**: A single composable 3D solid/cavity body with 24-element `MatterSample`, geometry, mass, temperature, moisture, `MicrobePopulation`, and electromagnetic/rotational port state.
- **StillAir**: How well unmoving air passes on heat, carbon dioxide and water, read off the molecules of `AirSample`s. Sets the warmth that flows between people who touch.
- **SurfaceMarkGrid**: A compact `16×16` physical micro-groove (`grooves_i8`) and mineral/charcoal pigment (`pigment_u8`) surface array on an `AssemblyInstance` created by `AlterSurface` strokes and weathered by rain/abrasion (zero serialized brain structs).
- **PlanetPhysicsConfig**: Planetary and atmospheric parameters inside `ScenarioConfig` (gravity, day length, year length, axial tilt, solar constant, surface pressure, O₂/CO₂ mass fractions, tectonic activity, mineral richness).
- **RunMode**: Explicit distinction between `CanonicalObserver` (strictly zero-intervention) and `PhysicsSandbox` (watermarked non-canonical testbench persisted in `SaveHeader` and telemetry).
- **SaveFile**: A versioned binary snapshot (`SaveHeader` v6 with `RunMode` + full `Simulation` state + canonical BLAKE3 `state_hash`) supporting exact replay and labeled "What-If" forks.
- **ScenarioConfig**: A versioned TOML configuration (`schema_version = 2`, `deny_unknown_fields`) defining seed, `RunMode`, climate, founding bands (`1..=500+`), `PlanetPhysicsConfig`, `EcologyDialConfig`, `HazardConfig`, grid size, and universal `SimulationConstants`.
- **SetupDraft**: The mutable World Setup Screen configuration state in `soc-viewer` paired with a live `< 30 ms` `WorldPreviewData` map before simulation tick 0.
- **SimController**: The background-thread simulation owner in `soc-viewer` that executes `ObserverCommand`s and publishes immutable `Arc<Simulation>` `SnapshotFrame`s.
- **StallDetector**: A log-scale frontier velocity tracker over `WorldEnvelopeSample` history that diagnoses stalled runs into named `StallSignature` causes.
- **SummarizedSettlement**: A group of people and their goods stepped at a coarse cadence with the same conserving body laws as the full simulation. Created by `Simulation::summarize_group` and undone by `expand_settlement`; people, goods, mass, energy, and learned state are conserved across both moves.
- **WorldEnvelopeSample**: A daily telemetry snapshot across all 6 capability axes (People, Survival & Free Time, Heat & Chemistry, Mechanics & Precision, Electricity & Light, Knowledge & Language).
- **WorldPatch**: One tile of terrain, water, and atmosphere tracking air columns, ground strata, sunlight, tide, active fire, forced airflow, and enclosure insulation.
- **WorldPreviewData**: A fast procedural snapshot of `CoarsePlanet` and `FineRegion` generated in `< 30 ms` for the interactive World Setup Screen map.
