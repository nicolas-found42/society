# Test harness spec

The harness runs the full simulation with no renderer, no sound, and no real-time clock. Every run is judged by physical conservation, capability growth, and stable knowledge and language. It is never judged by whether villagers mirror human history.

## Determinism contract

1. **No real-time clock and no thread-order effects.** Step sizes come from world state alone. All loops run in ascending ID order. Parallel jobs write to pre-allocated per-index buffers and merge in ID order.
2. **Separate random streams.** The 64-bit master seed splits by SplitMix64 into streams for world generation, wildlife, weather, and each person.
3. **Strict floating point.** No fused multiply-add. All sorts use `f32::total_cmp`.
4. **State-hash checkpoints.** At a regular interval, the canonical little-endian state is hashed with BLAKE3.

## Four headless modes

| Mode | Purpose | Pass or fail |
| :-- | :-- | :-- |
| Long-horizon sweep | Run many seeds and starting conditions (bare hands versus cache, varied climates) for long spans | Finishes with no invalid number, crash, invariant break, or memory growth |
| Determinism and save audit | Run a seed straight through; again with save and reload at the halfway point; again with 1 versus many threads | The state hash is bit-identical across all three |
| Tool-behavior fuzzer | Make thousands of random objects and test cutting, heating, bending, and conducting | A sharper edge lowers cut force; a thicker spine raises crush waste; higher grip inertia raises stamina cost |
| Fork replay | Load a save from just before a stall and change one physical constant or mind parameter | The change in capability growth shows the root cause |

## Telemetry sample

One sample of the whole world is written at a fixed interval of simulated time.

```rust
struct WorldEnvelopeSample {
    tick: u64,
    state_hash: [u8; 32],
    living_agents: u32,
    births_cum: u32,
    deaths_by_cause: [u32; 7],       // [starve, dehydrate, thermal, illness, wildlife, homicide, accident]

    // Survival and free time
    mean_surplus_margin: f32,        // 0.0 to 1.0, share of time free from urgent survival
    caloric_buffer_days: f32,        // Stored food / daily burn
    clean_water_buffer_days: f32,

    // Heat and chemistry
    max_controlled_temp_k: f32,      // Highest sustained temperature in a built vessel or hearth
    min_controlled_temp_k: f32,      // Lowest sustained temperature
    max_quench_rate_k_s: f32,        // Fastest controlled cooling
    min_controlled_cool_k_s: f32,    // Slowest controlled cooling (above 0)
    unique_mix_hashes_created: u32,  // Distinct mixtures produced
    max_solid_purity: f32,           // Highest single-material fraction in a refined solid
    max_delta_rx_harnessed: f32,     // Largest sustained Rx gap put to use

    // Mechanics and precision
    min_edge_radius_um: f32,         // Sharpest made edge
    min_feature_tolerance_um: f32,   // Smallest repeatable feature
    max_assembly_part_count: u32,    // Largest connected working assembly
    max_mechanical_power_w: f32,     // Peak sustained non-muscle power

    // Electricity and light
    max_controlled_voltage_v: f32,
    max_controlled_current_a: f32,
    max_switching_freq_hz: f64,      // Peak switching rate in any built circuit
    max_signal_range_m: f32,         // Longest decoded signal over wire, radio, or fiber
    max_channel_bitrate_bps: f64,    // Peak decoded information rate
    max_controlled_photon_ev: f32,   // Highest controlled light energy

    // Knowledge and language
    total_unique_causal_rules: u32,
    rules_lost_to_death_window: u32, // Rules whose last holder died unrecorded
    external_recorded_rules: u32,    // Rules stored on physical media
    emergent_lexicon_size: u32,      // Words with shared_agreement >= 0.5
    mean_lexicon_agreement: f32,     // Mutual understanding, 0.0 to 1.0
    mean_sensory_precision: [f32; 10], // Population average per sense channel
}
```

## Flight recorder

A fixed ring buffer holds the last 4,096 events: new capability records, invariant warnings, word coinages, assembly failures, deaths, and blocked sweeps. On any invariant failure or stall it is written to disk with the last snapshot as `repro_<seed>_<tick>.bin`.

## Stall measure

Each capability axis x is put on a log scale, with "smaller is better" axes such as edge radius inverted. Over a sliding window W, the frontier velocity is:

```latex
v_F(t) = \frac{1}{W} \sum_i \max\left(0,\ \tilde{x}_i(t) - \max_{\tau \le t - W} \tilde{x}_i(\tau)\right)
\qquad \tilde{x}_i = \ln\left(1 + \frac{x_i}{x_{i,0}}\right)
```

A run is stalled when the velocity stays under the stall threshold while people are alive. The six stall signatures are in section 9.2 of the PRD tab.

## One headless trial, step by step

1. Create the world from the seed and the start settings. Record the starting totals of each element.
2. Advance the world one step.
3. Check numbers and shapes for validity (INV-03). On failure, stop and write the reproduction file.
4. On the conservation cadence, check mass and energy (INV-01, INV-02). On failure, stop and write the reproduction file.
5. On the audit cadence, check for leaked knowledge (INV-05). On failure, stop and write the reproduction file.
6. On the sample cadence, write a telemetry sample and test for a stall. If stalled, record the diagnosis; stop only if the run was set to stop on stall.
7. If nobody is alive, end the run and report extinction.
8. Repeat from step 2 until the run length is reached, then report completion.

## Changes from the source texts

1. **Fixed 1/60-second ticks are replaced by variable time steps.** At 60 ticks per second, the source's longest sweep of 10 million ticks is about 46 simulated hours, and its 50,000-tick stall window is about 14 simulated minutes. All tick counts are restated in simulated time at Milestone 0 (OQ-12).
2. **Cross-architecture determinism is dropped.** Bit-identical results are required on Apple silicon only.
3. **Stalls and extinctions are valid results**, not test failures, unless a milestone's exit criteria say otherwise.
