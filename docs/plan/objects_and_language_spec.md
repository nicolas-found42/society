# Objects and language spec

Every object in the world is a unique assembly of parts with its own shape and material mix. The engine never tracks a "sword", a "knife", or a "Bronze Age". Two blades forged by two people differ in alloy, weight balance, thickness, curve, edge, handle, and joint tightness.

## Object data structures

```rust
struct MaterialMix {
    mat_ids: [u16; 4],        // Up to 4 blended materials from the 200-material list
    mass_fracs: [f32; 4],     // Must sum to 1.0 (e.g. 0.89 Cu, 0.09 Sn, 0.02 slag)
}

struct PartGeometry {
    length_m: f32,            // Overall length
    width_m: f32,             // Width
    thickness_m: f32,         // Spine / cross-section thickness
    curvature_inv_m: f32,     // 0.0 = straight; above 0 = curved (1 / radius)
    edge_radius_um: f32,      // Sharpness: ~0.05 obsidian flake, ~5 honed metal, ~5000 blunt rock
    bevel_angle_rad: f32,     // Wedge angle: slice vs. split vs. crush
    roughness_um: f32,        // Grip friction, light scatter, fluid drag
    hollow_vol_m3: f32,       // Inside volume (bowls, pipes, crucibles)
    com_offset_m: [f32; 3],   // Center of mass relative to the main axis
    inertia_diag: [f32; 3],   // Resistance to rotation (kg*m^2)
}

struct PhysicalPart {
    part_id: u64,
    mix: MaterialMix,
    geom: PartGeometry,
    mass_kg: f32,
    crystallinity: f32,       // From cooling rate, 0.0 to 1.0
    work_hardening: f32,      // From cold working, 0.0 to 1.0
    fatigue_damage: f32,      // Micro-fracture build-up, 0.0 to 1.0
    dopant_rx: f32,           // Solid-state Rx shift
    // New in this PRD (field names provisional):
    moisture: f32,            // Water content
    temp_history: f32,        // Summary of temperature exposure over time
    microbe_load: f32,        // Living germ population on or in the part
    chem_change: f32,         // Progress of slow chemical change (rot, rust, cooking)
}

struct AssemblyInstance {
    instance_id: u64,
    parts: SmallVec<[PhysicalPart; 8]>,
    joints: SmallVec<[PhysicalJoint; 8]>, // Pose, binding mix, shear and torque limit
    grip_point_m: [f32; 3],               // Where a person is holding it
}
```

## Tool-use math

Any object can be used for any task. There is no item class. How well it works comes from shape, weight balance, and materials at the point of contact.

**Cutting pressure.** Force F through an edge of radius r over a contact width w gives:

```latex
\sigma_{cut} = \frac{F}{w \cdot 2r}
```

The cut succeeds if this pressure exceeds the target's strength and the tool is harder than the target.

**Crush waste and control cost.** With spine thickness t, bevel angle θ, target depth d, mass m, distance from grip to center of mass Δr, and rotational inertia I about the grip:

```latex
\text{crush waste} \propto \frac{t \cdot \tan(\theta/2)}{d}
\qquad
\text{control cost} \propto m \cdot g \cdot \Delta r + I \cdot \omega
```

A long (0.85 m), heavy (1.2 kg), curved blade with a 4.5 mm spine can slice fruit, but it crushes much of the flesh and tires the wrist. A short (0.14 m), light (0.08 kg), thin (1.2 mm) straight blade does the same job with less waste and effort.

**Joints and enclosures.** Each joint has a load limit set by its binding material; past the limit it fails. Joined surfaces that block air and rain create an inside space with its own conditions.

## Behavior cache

When any assembly gives the same outputs for the same inputs over N consecutive steps, the engine stores that input-to-output map and replays it. The cache is dropped at once if temperature, fatigue, or physical contact disturbs any part.

| Cache format | Used for |
| :-- | :-- |
| Continuous map, with wear and failure limits | Analog machines: a waterwheel turning flow into torque, a coil and magnet turning torque into voltage |
| Lookup table | Circuits with clear on and off states |
| Channel model: signal strength, noise, delay, throughput | Two devices sending encoded symbols over wire, radio, or fiber |

Caches are named by function, such as "voltage-controlled switch 14". Protocols, routing, and any "internet" emerge from symbol conventions villagers build on top; they may look nothing like ours.

## Villager language

The engine keys things only by physical hashes of their mix and shape. Villagers invent the words.

```rust
struct LexiconEntry {
    token: [u8; 8],                   // Invented sound sequence
    referent_obs: [PropInterval; 10], // Perceived material properties tied to the word
    referent_geom: [PropInterval; 5], // Perceived length, mass, sharpness, curve, hollowness
    referent_affordance: [f32; 6],    // Seen outcomes: cuts, heats, holds liquid, conducts, hurts, feeds
    usage_count: u32,
    shared_agreement: f32,            // Share of nearby people who resolve it the same way
}
```

One person makes a new sound while showing or pointing at a thing. Over repeated successful exchanges, agreement rises. A word counts as shared at 0.5 agreement or higher. Isolated groups drift apart. Words become written glyphs once mark-making is discovered.

## Changes from the source texts

1. **The four named compilation tiers are removed.** One caching rule replaces them; the old tiers survive only as the three cache formats above.
2. **Four condition fields are added to `PhysicalPart`.** The names are provisional.
3. **The early JSON entity example is superseded.** It used a single 0-to-1 `edge_sharpness` value; edge radius in micrometres replaces it.
4. **Villagers start with no language**, as agreed.
