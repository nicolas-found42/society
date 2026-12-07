# Mind spec

Villagers never read a material ID or its true 13 values. They infer how matter behaves from what they sense and try, store that as cause-and-effect rules, and push further when survival leaves them free time.

## Senses

```rust
struct PerceivedChannel {
    value: f32,      // Noisy estimate of the true property
    precision: f32,  // 0.0 = blind, 1.0 = lab-grade measurement
}

struct ObsVec {
    // Bare senses (low to medium precision)
    density_est: PerceivedChannel,     // Hefting
    hardness_est: PerceivedChannel,    // Scratching, biting
    brittleness_est: PerceivedChannel, // Tapping, fracturing
    temp_est: PerceivedChannel,        // Touch, radiant glow
    optical_est: PerceivedChannel,     // Sight: luster, color, clarity
    bio_sensory: PerceivedChannel,     // Smell, taste, irritation
    // Hidden channels: precision is 0.0 until a physical event or instrument wakes them
    thermal_k_est: PerceivedChannel,   // Woken by holding heated objects
    magnetic_est: PerceivedChannel,    // Woken by seeing a lodestone attract
    electrical_est: PerceivedChannel,  // Woken by spark, shock, or a twitch from two metals
    bandgap_est: PerceivedChannel,     // Woken by one-way current, light emission, or light-driven current
}
```

Instruments a person builds (balance scale, thermometer, compass needle, wire-coil meter) raise precision toward 1.0 in their workspace. That is what lets them tell similar alloys or doped crystals apart.

## Drives

Every decision scores survival drives, sub-goals, curiosity, and social drives. Curiosity is rewarded by learning progress for a rule r:

```latex
LP(r) = \max\left(0,\ MSE_{prev}(r) - MSE_{curr}(r)\right) + \beta_{novel} \cdot [\,samples(r) < 3\,]
```

Curiosity is gated by the survival surplus, a value from 0 to 1 derived from stored food, clean water, and shelter:

```latex
W_{curiosity} = W_{max} \cdot surplus^{2}
```

## Rule memory

Each person owns a fixed bank of 256 rules and a ring of their last 64 trials. No memory is allocated while thinking.

```rust
struct PropInterval {
    min: f32,
    max: f32,
    active: bool, // false = this property does not matter to the rule
}

struct CausalRule {
    id: u16,
    pre_a: [PropInterval; 10],     // Perceived signature of the main thing
    pre_b: [PropInterval; 10],     // Optional second thing: reagent, tool, electrode
    env: [PropInterval; 6],        // Control axes: [T, P, vent, dT/dt, V_ext, I_uv]
    action: ActionOp,              // Strike, Grind, Heat, Mix, ApplyVoltage, ...
    delta_pred: OutcomeVec,        // Predicted result
    mse_prev: f32,                 // Average error, earlier window
    mse_curr: f32,                 // Average error, current window
    samples: u16,
    last_used_tick: u32,
    grad_hint: [f32; 6],           // How strongly each control axis changes the result
}
```

**On success** (error below the threshold): widen the intervals to include the new case. If a property spans more than 70% of its observable range across successes without changing the result, mark it inactive. Update the gradient hint for each control axis.

**On surprise** (error above the threshold): do not overwrite. Find the one dimension d\* where the failed case sits furthest from past successes:

```latex
d^{*} = \arg\max_{d} \frac{|x_{fail,d} - \mu_{succ,d}|}{\sigma_{succ,d} + \delta}
```

Narrow the old rule along d\* to exclude the failure, and start a sibling rule for the new result.

## Experiment strategies

| Strategy | When it is used | What the person does |
| :-- | :-- | :-- |
| Trying things | High curiosity, few rules about nearby objects | Apply an untried basic action (strike, rub, submerge, heat, bind) to the least-sampled kind of thing |
| One-variable sweep | A rule shows a control axis matters, or has an untested boundary | Hold everything fixed and push one axis just past its tested limit. If the workspace cannot reach it, the target becomes a sub-goal. |
| Working backward | A target condition is unmet | Search own rules, at most 4 steps deep, for ones that move that axis the right way |
| Cross-testing | A new operator or sense has just been gained | Apply it to one sample from every known kind of material, with a novelty bonus |

## The thinking loop

Each time a person thinks, they run these steps in order. Each person has their own seeded random stream, so results are reproducible.

1. Update body drives and the survival surplus. Set the curiosity weight.
2. If an experiment just finished, update rule memory and check whether a hidden sense woke.
3. If survival urgency is over its threshold, plan toward the top need by working backward up to 4 steps. If no plan exists, forage.
4. Otherwise score candidate experiments:
   - Sweeps: curiosity weight × (learning progress + 0.35 × gradient strength).
   - Cross-tests on newly gained operators or senses.
   - If nothing scores above the minimum, try something new on an unknown nearby object.
5. Carry out the best-scoring action.

## Passing knowledge on

- **Watching:** a person who sees a rule succeed copies it with a sample count of 1. Teaching lowers the failure penalty while the learner repeats the steps.
- **Records:** after a lasting mark-making rule is discovered, a person can write high-confidence rules or assembly plans onto an object. Reading the object loads them.
- **Specialization:** when the 256 slots fill, the least-recently-used, low-value rules are dropped. Someone fed by others loses foraging rules and gains craft rules.

## Guardrails

- **Noise filter:** error is measured only on the results of the person's own actions. A rule whose error stops falling after 10 trials is penalized, so people walk away from randomness.
- **Safety:** sweep scores are multiplied by a risk discount learned from past pain and injury.
- **Skill bundling:** a multi-step plan that succeeds 5 times collapses into one bundled action, so 4-step planning can stack simple skills into long processes.

## Example discovery traces

These show what the rules make possible. They are not scripted. Material names are developer labels.

| Domain | What the person notices | Axis they sweep | What they work backward to | Result |
| :-- | :-- | :-- | :-- | :-- |
| Heat and metal | Copper ore softens near hot embers | Temperature, upward | Enclose the fire, switch to charcoal, force air in | 1,358 K melts copper, then 1,811 K melts iron. Sweeping cooling rate with a water plunge finds hardened steel. |
| Chemistry and electricity | Copper and zinc in salty or sour liquid give a shock and bubbles | Voltage, upward, then cross-tests on liquids | Stack cells in series past 4.2 V | Brine splits into lye and chlorine. Molten aluminium ore gives aluminium. |
| Semiconductors | Quartz and coke at about 2,000 K give a shiny brittle solid | Cooling rate, downward; voltage direction | Purify, pull a slow crystal, bring it into hot contact with dopants | Current flows far more easily one way than the other: a diode, then a three-terminal switch. |

## Changes from the source texts

1. **Thinking runs on events**, with a ceiling of 4 times per simulated second, instead of a constant 4 times per second (OQ-18).
2. **Starting reflexes are defined.** The source said "no survival instincts beyond basic physical drives"; the agreed reflexes are listed in section 5.4 of the PRD tab.
3. **Social memory is added** as a requirement; its structure is not designed (OQ-11).
