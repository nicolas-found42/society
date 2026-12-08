# Glossary — Twelve Humans

Canonical vocabulary used across the engine, viewer, CLI, and documentation. Every term below has one exact sense.

- **AssemblyInstance**: One or more `PhysicalPart`s joined by `PhysicalJoint`s. Every tool, vessel, shelter, kiln, machine, and circuit is an `AssemblyInstance`.
- **BehaviorCache**: A recorded input-to-output map (`ContinuousMap`, `LookupTable`, or `ChannelModel`) attached to a stable `AssemblyInstance` and invalidated immediately on physical disturbance.
- **CadenceTier**: One of four state-driven simulation step intervals (`Fast`, `Thinking`, `Body`, `Macro`). Chosen strictly from world state, never from the wall clock.
- **CausalRule**: One entry in a villager's 256-slot rule bank mapping perceived property intervals (`pre_a`, `pre_b`), control axes (`env`), and an `ActionOp` to a predicted `OutcomeVec`.
- **ConditionRates**: Per-material rates for moisture uptake, biological decay, chemical corrosion, and thermal transformation used by Subsystem E.
- **FineRegion**: An active `N × N` grid of `WorldPatch`es simulated at full detail around living humans, paired with a 64×32 `CoarsePlanet`.
- **FlightRecorder**: A fixed 4,096-event ring buffer capturing physical firsts, births, deaths, word coinages, assembly failures, invariant warnings, and stall detections.
- **LexiconEntry**: An invented non-English phonetic token (`[u8; 8]`) paired with perceived property intervals, geometry intervals, affordances, and `shared_agreement`.
- **MaterialMix**: A normalized blend of up to 4 material IDs from the 200-material basis whose mass fractions sum to 1.0 within `1e-5`.
- **MaterialProps**: The 13 continuous physical properties of a substance or blend (`density_g_cm3`, `hardness_mohs`, `brittleness_0_1`, `tensile_mpa`, `thermal_ceiling_k`, `combustion_mj_kg`, `thermal_cond_w_mk`, `log10_elec_cond_s_m`, `bandgap_ev`, `optical_clarity_0_1`, `magnetic_index_0_9`, `rx_polarity`, `bio_utility`).
- **ObsVec**: A 10-channel masked sensory observation vector (6 bare senses plus 4 hidden channels starting at precision `0.0`). Never exposes material IDs or English names.
- **ObserverCommand**: A read-only control command (`SetPaused`, `SetSpeed`, `StepOnce`, `RunDays`, `Save`, `Load`, `ForkCuriosity`, `SetAutoPause`, `Shutdown`) sent from the viewer UI thread to `SimController`.
- **PhysicalMark**: A lasting physical record (`Incised`, `Pigment`, or `MagneticOrSolidState`) inscribed onto an `AssemblyInstance` carrying serialized rule payload.
- **PhysicalPart**: A single solid or fluid body with a `MaterialMix`, `PartGeometry`, mass, temperature, processing state (`crystallinity`, `work_hardening`, `fatigue_damage`, `dopant_rx`), and condition state (`moisture`, `temp_history`, `microbe_load`, `chem_change`).
- **SaveFile**: A versioned binary snapshot (`SaveHeader` + full `Simulation` state + canonical BLAKE3 `state_hash`) supporting exact replay and labeled "What-If" forks.
- **ScenarioConfig**: A versioned TOML configuration (`schema_version = 1`, `deny_unknown_fields`) setting seed, climate, drop season, start kit, sex ratio, harshness, grid size, and universal `SimulationConstants`.
- **SimController**: The background-thread simulation owner in `th-viewer` that executes `ObserverCommand`s and publishes immutable `Arc<Simulation>` `SnapshotFrame`s.
- **SocialMemory**: A fixed 64-slot per-person table of remembered individuals tracking `kinship`, `familiarity`, `trust`, `favors_owed`, and `grievance`.
- **StallDetector**: A log-scale frontier velocity tracker over `WorldEnvelopeSample` history that diagnoses stalled runs into one of 6 named `StallSignature` causes.
- **SummarizedSettlement**: A group of people and their goods stepped at a coarse cadence with the same body laws as the full simulation (metabolism, digestion, water, heat exchange). Created by `Simulation::summarize_group` and undone by `expand_settlement`; people, goods, mass, energy and learned rules are conserved across both moves.
- **ACTION_SLOT_S**: The longest single action (600 s) before a person decides again; stages 3–5 of the tick repeat once per slot.
- **WorldEnvelopeSample**: A daily telemetry snapshot across all 6 capability axes (People, Survival & Free Time, Heat & Chemistry, Mechanics & Precision, Electricity & Light, Knowledge & Language).
- **WorldPatch**: One tile of terrain, water, and atmosphere tracking 11 `AirState` variables, 10 `GroundState` variables, sunlight, tide, active fire, forced airflow, and enclosure insulation.
