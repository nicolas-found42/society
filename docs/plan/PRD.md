# Twelve Humans (working title) — Deep Simulator PRD

Dec 7, 2026 · @Nicolas

**Subtitle:** Master architecture, systems specification, invariants, and verification blueprint

## 1. Document Control & Project Metadata

| Field | Value |
| :-- | :-- |
| **Project / Code Name** | Twelve Humans (working title; no name has been chosen) |
| **Document Version** | v0.1 — Draft |
| **Status** | Draft |
| **Author / Lead Architect** | @Nicolas (solo builder, with AI help) |
| **Stakeholders / Reviewers** | None. This is a personal project with no ship date. |
| **Target Platforms & Hardware** | macOS on Apple silicon only. Reference machine: M5 Pro with 48 GB of memory. |
| **Core Tech Stack** | Rust engine. Headless command-line runner. Detailed 2D viewer. Simulation math runs on the CPU only; the graphics chip only draws the view. |
| **Determinism Tier** | Same-architecture deterministic: bit-identical on Apple silicon across repeat runs, save/reload, and thread counts. |
| **Linked Specs & ADRs** | Four spec tabs in this doc (Materials, Objects and language, Mind, Test harness) and the file `materials_basis_v1.csv` (all 200 material rows). |
| **Last Updated** | 2026-12-07 |

## 2. Executive Vision, Simulation Thesis & Non-Goals

### 2.1 Core Simulation Thesis

**One-sentence pitch:** Drop 12 adult humans with zero knowledge into a world as deep as ours, never intervene, and see how far they get on the road from bare hands to the internet.

**What makes it different:** This is a real simulation, not a strategy game. Nothing is scripted and nothing is named in advance. There are no recipes, tech trees, eras, item types, or building types. A "granary" does not exist until villagers learn that food left out goes bad and build something that keeps it good for longer.

**Tagline:**

> Drop 12 adult humans into a simulated world with zero knowledge of anything. Give them no intervention and complete free will to live, discover, learn, invent, and create. How far can they get?
>
> This immersive simulation creates a world as deep as our world. The 12 humans start with either a small cache of items or nothing at all. When they start with nothing, they have only their hands. They have no clothing, no food, and no shelter.
>
> They are free to do literally anything. They must learn how to keep themselves alive. They can hunt, fish, gather, or choose any other action first. They discover new things and find new ways to do them. They make tools and invent new tools to use. They build structures when the time comes.
>
> They are as mortal as humans. Lack of food kills them. Lack of water kills them. The elements can kill them. They can get sick. Animals can kill them. They can also kill each other for any reason.
>
> First, they must survive the elements, feed themselves, get clean water, get warmth, and reproduce. When these basics become abundant enough, they gain time to learn. They use that learning to improve their knowledge and advance society. They can reach our current time in humanity the same way we did. They can go from nothing to the internet along any path their simulated world takes.

**Primary emergent phenomenon:** Everything above bare survival must arise from physical rules and from what villagers learn. That covers tools, fire, shelter, storage, language, teaching, specialized work, written records, machines, and in the end long-distance networks.

**User role:** Zero-intervention observer. The user sets up a world and presses start. After that they can pause, change speed, save, move the camera, and inspect anything. They can never touch the world or the humans. Re-running a save with one setting changed counts as a new run.

### 2.2 Design Pillars & Priority Hierarchy

When two requirements conflict, the higher pillar wins. This order is a proposal (see OQ-02).

1. **Everything emerges from primitives.** No recipes, tech trees, eras, or pre-named items, buildings, or social roles.
2. **No intervention and no leaked knowledge.** Villagers know only what they sensed, tried, were shown, or read. Nobody rescues them.
3. **Conservation and determinism.** Matter and energy are never created from nothing. The same seed and settings always give the same world.
4. **Legibility for the observer.** Any outcome can be traced back to its exact causes, even though nothing has a built-in English name.
5. **Long-horizon speed.** Runs must cover many generations in a practical amount of real time on one Mac.

### 2.3 Explicit Anti-Patterns & Non-Goals

**Forbidden shortcuts:**

- Recipes of the form A + B = C, unlock lists, or milestone triggers.
- Item classes, building types, or any hub that resources are tied to.
- Rescue events, hints, or tutorials when the group struggles or shrinks.
- Villagers reading true material values or material IDs.
- English labels inside villager minds or villager language.
- Mass or energy that appears or vanishes without a physical cause.
- Tuning that mentions a specific material, object, or invention. Tuning is allowed only on constants that apply to everyone and everything at all times.

**Out of scope for every version:**

- Any control over villagers or the world after start.
- 3D graphics.
- Multiplayer or online features.
- Platforms other than Apple silicon.
- Minds driven by a language model.
- Quests, win states, or scripted events.
- Modding support.

**Out of scope for v1 only:**

- Sound.
- New species evolving.

### 2.4 Target User Personas & Usage Modes

There is one user: the builder. They use three modes.

| Mode | Primary user goal | Required controls & outputs |
| :-- | :-- | :-- |
| **Watching** | Watch a run unfold, inspect people and things, pause and trace causes | Detailed 2D view, overlays, inspectors, speed controls |
| **Setup and forks** | Choose starting conditions; re-run a save with one setting changed | Setup screen, saved presets, fork-from-save as a new run |
| **Headless batch** | Run many seeds over long spans to test the engine and measure outcomes | Command-line runner, seed sweeps, telemetry files, pass/fail exit codes |

## 3. Simulation Scope, Fidelity Boundaries & Scales

### 3.1 Fidelity & Abstraction Ledger

Each domain is modeled at one of four tiers: from first principles, by a simplified formula (parametric), as a fixed outside input (boundary), or as emergent only (the engine supplies no concept at all).

| Domain | Tier | Resolution | Simplifications and reasons |
| :-- | :-- | :-- | :-- |
| **Space and terrain** | Parametric | A whole generated planet stored coarsely. Top-down 2D map with height above ground and depth below ground as layers. Fine detail only where humans are or have been. | Landforms and ore deposits are fixed when the world is made. Water, soil, and plant cover change over time. |
| **Materials and chemistry** | First principles | 200 materials, each with 13 continuous properties. About 55 are raw and exist at world creation; the rest appear only when someone makes them. Objects can blend up to 4 materials. | The list is fixed, so nobody can make a substance outside it and its blends. One signed scale (Rx) covers acids, bases, burning, refining, batteries, and doping. No atoms. |
| **Condition and decay** | First principles | Every object carries moisture, temperature history, microbe load, and chemical change. Its surroundings drive these values. | One rule for all matter. Meat rotting, grain moulding, wood decaying, iron rusting, and clay drying all come from it. There is no separate food system. |
| **Air, heat, and weather** | Parametric | Each patch tracks oxygen, carbon dioxide, water vapor, smoke, pressure, temperature, humidity, and wind. | Weather emerges from these values and is never scripted. It is computed coarsely by region and finely near people. The level of detail is set by benchmark (section 10). |
| **Sun, moon, seasons, tides** | Boundary | Sun angle from latitude, season, and time of day. Moon phase sets night light and tides. | A fixed, repeating sky cycle. |
| **Ground and water** | Parametric | Soil moisture and fertility per patch. Standing and flowing water. | Water moves by simple downhill and soak-in rules. |
| **Plants and animals** | First principles near people | Near people, each plant and animal is an individual that grows, eats, breeds, dies, and decays. Far away, only counts are kept. | Offspring inherit traits with small random changes. The starting species are designed. No new species evolve in v1. |
| **Human bodies** | First principles | Per person: energy, water, body temperature, injury, pregnancy, infancy, and ageing at real human timings. | Size, strength, and disease resistance are inherited from both parents. Harm from inbreeding is on by default. |
| **Sickness** | First principles | Germs are living things that sit in water, food, waste, corpses, and hosts. | They spread by contact and multiply by the condition rule. Survivors gain resistance. |
| **Minds** | First principles | Each person has masked senses, drives, and a memory of at most 256 cause-and-effect rules. | Minds are numeric rule systems. No language model is used. |
| **Language** | Emergent only | Villagers coin sound tokens for things they perceive. Words spread when others agree on the meaning. | Villagers start with no language. Separate groups drift apart in speech. |
| **Society and trade** | Emergent only | Each person remembers other individuals: kinship, trust, favours owed, and grievances. | The engine has no idea of ownership, trade, marriage, leaders, money, or law. |
| **Objects and structures** | First principles | Every object is a unique assembly of parts and joints with its own shape and material mix. | A shelter or kiln is any set of joined surfaces that blocks air and rain. There is no build menu. |
| **Machines and electronics** | First principles, then cached | Simulated directly at first. Any assembly that behaves the same way for long enough gets its behavior cached. | The cache is dropped the moment the assembly is disturbed. There are no named tiers. |

### 3.2 Spatial & Temporal Scale Specification

**Coordinates and precision:** SI units throughout. Positions sit on a planet with latitude, shown as a top-down map with height and depth layers. The number format for world positions is open (OQ-06). The planet size and the fine-detail patch size are open (OQ-15).

**Base tick:** There is no single fixed tick. Fine steps run only where something fast is happening. Coarse steps run everywhere else. Step sizes are chosen by a fixed rule from world state alone, never from the real-time clock, so the same seed still gives the same world.

| Cadence tier | Interval | What runs | Reason |
| :-- | :-- | :-- | :-- |
| **Fast** | 1/60 of a simulated second | Strikes, fractures, fire, fast reactions, circuits. Only in places where one of these is active. | Keeps fast physics stable. |
| **Thinking** | On events, at most 4 times per simulated second | A person decides again when a plan step ends, a need crosses a threshold, or something surprises them. | Constant-rate thinking would be too slow to reach year-scale runs. |
| **Body and surroundings** | Simulated minutes | Hunger, thirst, body temperature, local weather, condition change of objects. | These change slowly. |
| **Macro** | Simulated hours to one day | Plant growth, far-away populations, regional weather, ageing, snapshots, telemetry. | Long-horizon processes. |

The intervals above are starting values. Milestone 0 measures them and sets the final numbers.

**Time compression:** The viewer offers pause, single step, real time, several faster speeds, and maximum. Headless runs always go at maximum. The starting target is one simulated year per minute of real time for a small group. That target is a proposal to be measured at Milestone 0 (OQ-04).

## 4. Foundational World Model & Conservation Invariants

### 4.1 Ontological Primitives & Canonical Property Basis

Everything in the world reduces to eight primitive types.

| Primitive | What it is |
| :-- | :-- |
| **Material** | One of 200 substances, each a fixed record of 13 numbers measured at 293 K and 1 atm. |
| **Part** | One solid piece: a blend of up to 4 materials, a shape, a mass, and a condition. |
| **Assembly** | Parts held together by joints. Every tool, structure, and machine is an assembly. |
| **World patch** | One piece of ground, water, and air with its own environment values. |
| **Living thing** | A plant, animal, human, or germ. Its body is made of materials and obeys the same rules. |
| **Energy** | Heat, light, motion, chemical, and electrical energy. It is always accounted for. |
| **Knowledge record** | A cause-and-effect rule in a person's head, or marks on a physical object. |
| **Word** | A sound token a villager coined, tied to what they perceived. |

**The 13 material properties.** The valid ranges below are the lowest and highest values in the 200-row table.

| Symbol | Name | Units | Range in table | Role in the simulation |
| :-- | :-- | :-- | :-- | :-- |
| ρ | Density | g/cm³ | 0.00009 to 21.45 | Mass, floating, impact force, sound |
| H | Hardness | Mohs, 0 to 10 | 0 to 10 | Scratching, grinding, cutting wear. 0 means fluid or gas. |
| B | Brittleness | 0 to 1 | 0 to 0.99 | Above 0.80 it chips into sharp edges. Below 0.20 it bends or draws into wire. |
| σ | Tensile strength | MPa | 0 to 50,000 | Rope load, beam limits, pressure vessels, springs |
| Tm | Thermal ceiling | K | 20 to 4,510 | Melting point for solids, char point for organics, boiling point for gases |
| Ef | Combustion energy | MJ/kg | 0 to 120 | Fire heat, furnace peak temperature, engines |
| k | Thermal conductivity | W/(m·K) | 0.009 to 4,000 | Cookware, insulation, clothing warmth, cooling |
| logσe | Electrical conductivity | log₁₀ of S/m | −18 to +7.9 | Insulator, semiconductor or electrolyte, metal conductor |
| Eg | Bandgap | eV | 0 to 10 | 0 is metallic. 0.5 to 3.6 is semiconductor. 4 to 10 is insulator. |
| Opt | Optical clarity | 0 to 1 | 0 to 0.999 | Lenses, masks, displays, optical fiber |
| μ | Magnetic index | 0 to 9 | 0 to 9 | 0 is non-magnetic. 1 to 5 is soft magnet. 6 to 9 is permanent magnet. |
| Rx | Donor / redox polarity | −1 to +1 | −0.98 to +0.98 | Negative gives electrons (fuel, alkali, N-type). Positive takes them (oxidizer, acid, P-type). |
| Bio | Bio-utility / toxicity | −1 to +1 | −1 to +0.95 | −1 is lethal. 0 is inert. +1 is food. |

**One Rx scale, three effects.** No separate rule exists for any of these:

- **Batteries:** two conductors with different Rx in a conducting fluid give a voltage in proportion to the Rx gap.
- **Etching and refining:** materials with strong, opposite Rx react in proportion to the Rx gap and to temperature.
- **Diodes and transistors:** two semiconductor solids with opposite Rx, joined, pass current one way only.

**Per-object condition values.** Each part also carries values that change over time:

- Moisture, temperature history, microbe load, and chemical change (new in this PRD).
- Crystal structure from cooling rate, hardening from cold working, fatigue damage, and dopant shift.

How fast each material takes up water, rots, or rusts has not been written yet (OQ-07).

**Per-patch environment values.** Each world patch tracks:

- **Air:** oxygen, carbon dioxide, water vapor, smoke, pressure, temperature, humidity, wind.
- **Light:** sunlight and night light.
- **Ground and water:** soil moisture, soil fertility, standing water, flowing water, tide level.

### 4.2 Hard Conservation Laws & Mathematical Invariants

Every invariant is checked by automated tests and by watchdogs during runs. A failure stops the run and writes a reproduction file named `repro_<seed>_<tick>.bin`. In batch mode it flags the seed and moves on.

| ID | Law | Assertion | Tolerance | Checked |
| :-- | :-- | :-- | :-- | :-- |
| **INV-01** | Mass is conserved per element | World mass now, minus world mass at start, minus what crossed the boundary, is zero | Under 0.0001 kg | Once per simulated second |
| **INV-02** | Energy is conserved | Stored energy now, minus stored energy at start, minus sunlight in, plus radiation out, is zero | Not yet set (OQ-12) | Once per simulated second |
| **INV-03** | Numbers stay valid | No NaN or infinity. Mass is never negative. Edge radius is above zero. Blend fractions sum to 1 within 0.00001. Temperature is at least 2.7 K. | Zero | Every step |
| **INV-04** | Determinism | The same seed and settings give the identical state hash across repeat runs, save and reload, and 1 versus many threads | Zero bits | Every change to the code |
| **INV-05** | No leaked knowledge | Rules and words hold no material IDs and no built-in text. No rule uses a sense the person has not yet gained. | Zero | Every 4 simulated seconds |
| **INV-06** | Tool behavior stays realistic | A sharper edge lowers cutting force. A thicker spine wastes more. A heavier, longer tool costs more stamina. | Direction must hold | Before every merge, plus nightly |
| **INV-07** | Cause before effect | No entity reads state from a future step or writes out of order | Zero | Built into the update order |

The check intervals come from the source texts, which counted in fixed 1/60-second ticks. Milestone 0 restates them for variable time steps.

## 5. Core Simulation Subsystems & Coupling Architecture

### 5.1 Master Tick Execution DAG (Strict Update Order)

Every step runs these seven stages in this order. Within a stage, work is done in ascending ID order.

1. **Sky and outside inputs.** Update sun position, moon phase, and tides. The only user commands are pause, speed, and save, and they never change the world.
2. **Environment.** Update air, heat, water flow, weather, reactions, and the condition of every object.
3. **Bodies and senses.** Update hunger, thirst, body temperature, health, and tiredness. Work out what each person can perceive.
4. **Minds.** Update memory, weigh drives, and choose an action. This stage writes intentions only.
5. **Resolve and act.** Settle competing actions, then carry out movement, strikes, joins, transfers, and damage.
6. **Life and structures.** Handle growth, births, deaths, structure failure, enclosure detection, behavior caches, and marks on objects.
7. **Checks and commit.** Run invariant checks, write telemetry, hash the state, and swap buffers.

### 5.2 Subsystem Coupling Matrix

| Producer | Consumer | What is passed | How | Known feedback loops |
| :-- | :-- | :-- | :-- | :-- |
| Sky | Air, heat, weather | Sunlight, heating, tides | Read-only snapshot | Seasons drive the food supply. |
| Air, heat, weather | Condition and decay | Temperature, humidity, oxygen | Read-only snapshot | A storage building changes the conditions inside it, decay slows, surplus grows. |
| Fire and reactions | Air | Heat, smoke, oxygen used | Per-patch update | Forced air makes fire hotter (positive). Fire in a closed space fouls the air (negative). |
| Condition and germs | Human bodies | Spoiled food, foul water | Contact and eating | Sickness teaches avoidance, which lowers sickness. |
| Plants and animals | Human bodies | Food, hides, fibers, threats | Spatial query | Over-harvesting leads to famine, population drop, then regrowth. |
| Human bodies | Minds | Drives and survival surplus | Per-person state | Better tools give surplus, surplus gives curiosity, curiosity gives discovery. |
| Minds | Objects and structures | Intended actions | Command queue | Better shelter and storage raise surplus. |
| Minds | Other minds | Demonstrations, words, marks | Line of sight; physical records | Teaching spreads rules. Deaths remove rules that were never passed on. |
| Objects and structures | Behavior cache | Stable input-to-output behavior | Detection over time | Caches make large machines affordable to simulate. Any disturbance drops the cache. |

### 5.3 Detailed Subsystem Specifications

Minds are specified in section 5.4. Data structures are in the spec tabs.

#### Subsystem A: Sky

- **Owns:** sun position, moon phase, tide level, time of day, day of year.
- **Laws:** a fixed, repeating cycle. Sun angle comes from latitude, season, and time of day. Moon phase sets night light and tides.
- **Reads:** the world clock. **Writes:** sunlight and tide values for every patch.
- **Expected emergence:** day and night routines, seasons of plenty and want, tidal shore food.
- **Known pathologies:** none expected; it is a pure function of time.

#### Subsystem B: Air, heat, and weather

- **Owns:** per-patch oxygen, carbon dioxide, water vapor, smoke, pressure, temperature, humidity, and wind.
- **Laws:** heat and gases flow between neighboring patches. Weather emerges from sun heating, moisture, pressure, and terrain. Pressure falls with height.
- **Stability:** exchange per step is capped so two patches cannot overshoot each other. All exchanges conserve mass and energy.
- **Reads:** sky, terrain, fires, breathing. **Writes:** patch air values, rain, snow, wind.
- **Expected emergence:** storms and droughts, smoke filling a closed hut, fires that burn hotter with forced air, water that boils at a lower temperature high up.
- **Known pathologies:** oscillation between patches; mismatch where a fine region meets a coarse region.

#### Subsystem C: Ground and water

- **Owns:** soil moisture, soil fertility, standing water, flowing water.
- **Laws:** water runs downhill, soaks in, and evaporates. Fertility falls with harvest and rises with decay and waste.
- **Reads:** rain, terrain, plant uptake, decay. **Writes:** soil and water values.
- **Expected emergence:** rivers, floods, dry seasons, soil that tires under repeated planting.
- **Known pathologies:** water lost or created at patch borders.

#### Subsystem D: Materials and reactions

- **Owns:** the material mix, phase, and temperature of all matter.
- **Laws:** a small set of physical operators changes matter when energy is applied. Results come from property math, never from a recipe.
  - Mechanical: Strike, Grind, Bend, Cut, Bind, Spin, Press.
  - Thermal: Heat, Cool, Insulate, Ventilate.
  - Chemical: Mix, Dissolve, Ferment, React, Refine.
  - Electromagnetic: Conduct, Induce, Store, Switch, Radiate.
- **Stability:** reaction amounts per step are capped by the reactants present. Phase changes account for the heat they absorb or release.
- **Reads:** actions, temperatures, air values. **Writes:** new mixes, heat, gases, residue.
- **Expected emergence:** striking brittle stone gives a sharp flake. Fuel, enclosure, and forced air together cross the temperature needed to melt ore. Two unlike metals in salty water give a current.
- **Known pathologies:** very fast reactions that need tiny steps; division by zero on near-empty volumes.
- The operator list above is from the source text and is not final (OQ-17).

#### Subsystem E: Condition and decay

- **Owns:** each object's moisture, temperature history, microbe load, and chemical change.
- **Laws:** one rule for all matter. The surroundings (temperature, humidity, oxygen, time) drive each value at a rate set by the material.
- **Reads:** patch air values, enclosure state, contact with other objects. **Writes:** condition values; changed material properties, including toxicity.
- **Expected emergence:** meat left out makes people sick. Dry, cool, closed spaces keep grain longer. Wooden structures rot and burn sooner than brick ones. Villagers learn this and build storage.
- **Known pathologies:** per-material rate numbers do not exist yet (OQ-07).

#### Subsystem F: Objects, joints, and structures

- **Owns:** every part's shape and mass, every joint, and every assembly.
- **Laws:** any object can be used for any task. How well it works comes from its shape, weight balance, and materials at the point of contact.
  - A cut succeeds when force divided by contact area exceeds the target's strength and the tool is harder than the target.
  - A thicker wedge crushes more of what it cuts. A long, heavy tool costs more stamina and control.
  - Each joint has a load limit set by its binding material. Past that limit it fails.
  - Joined surfaces that block air and rain create an inside space with its own conditions.
- **Reads:** actions, material properties. **Writes:** new shapes, fractures, wear, joint failures, enclosures.
- **Expected emergence:** knives, axes, containers, shelters, kilns, and storage, none of them named by the engine.
- **Known pathologies:** division by zero on ultra-thin edges; stiffness blow-ups in large assemblies.

#### Subsystem G: Behavior cache

- **Owns:** cached input-to-output maps for stable assemblies.
- **Laws:** when any assembly gives the same outputs for the same inputs over enough consecutive steps, its behavior is stored and replayed. A change in temperature, wear, or physical contact drops the cache at once.
- **Cache formats:** a continuous map for analog machines, a lookup table for on/off logic, and a channel model (signal strength, noise, delay, throughput) for signal links. These are formats, not tiers.
- **Reads:** assembly inputs and outputs. **Writes:** cache entries.
- **Expected emergence:** large machines and circuits stay affordable to simulate.
- **Known pathologies:** a stale cache hides a real change. Cached and uncached results must match in tests.
- Caches are named by what they do (for example "voltage-controlled switch 14"), never by a human invention.

#### Subsystem H: Plants and animals

- **Owns:** individuals near people; population counts elsewhere.
- **Laws:** growth depends on sunlight, water, temperature, and soil. Animals eat, move, breed, flee, and attack. Offspring inherit traits with small random changes. The dead become organic matter and decay under Subsystem E.
- **Reads:** sky, air, soil, water. **Writes:** bodies, food, seeds, attacks on humans.
- **Expected emergence:** seasonal food, over-hunting, and, later, farming and taming through inherited variation.
- **Known pathologies:** a jump when a region switches between counts and individuals. The starting species list is not designed yet (OQ-09).

#### Subsystem I: Human bodies

- **Owns:** each person's energy, water, body temperature, injuries, health, age, pregnancy, and inherited traits.
- **Laws:** activity burns energy and water. Body temperature follows air temperature, wind, and wetness. Pregnancy, infancy, and ageing run at real human timings.
- **Death causes:** starvation, dehydration, heat or cold, illness, animals, other humans, accidents.
- **Reads:** food and water taken in, surroundings, injuries. **Writes:** drives, health, births, deaths.
- **Expected emergence:** a real need for fire, clothing, and shelter; a population that can grow past 12.
- **Known pathologies:** every seed ends in early death (see RSK-02).

#### Subsystem J: Germs and sickness

- **Owns:** germ populations in water, food, waste, corpses, and hosts.
- **Laws:** germs spread by contact and multiply under Subsystem E. Infection harms the host. Survivors gain resistance.
- **Reads:** condition values, contact events. **Writes:** infections, recovery, death.
- **Expected emergence:** villagers link bad food and foul water to sickness; later, waste and corpses are kept away from living areas.
- **Known pathologies:** one outbreak wipes out all 12. The germ list is not designed yet (OQ-09).

### 5.4 Agent Architecture & Cognition Specification

**What the 12 start with.** They are adults with body control, senses, and felt drives: hunger, thirst, cold, pain, fear, tiredness, sex drive, and attachment. They have newborn-level reflexes: thirst pulls toward water, hunger toward mouthing things, infants nurse. They can imitate. They have no language and no facts. They do not know which plants are safe, what fire is, what a tool is, or that sex leads to babies. Children are born the same way and learn by watching.

**Perception model.** A person never sees a material's true values or its ID. They get a noisy estimate on ten channels, each with a precision from 0 (blind) to 1 (lab-grade).

- **Six bare senses:** weight by hefting, hardness by scratching or biting, brittleness by tapping, temperature by touch or glow, appearance by sight, and smell, taste, or irritation.
- **Four hidden channels** that start at zero: heat flow, magnetism, electricity, and bandgap effects.
- A hidden channel wakes at coarse precision when the person witnesses its effect, such as a lodestone snapping to iron or a tingle from two metals in salty water.
- Instruments the person builds (a balance, a thermometer, a compass needle, a wire-coil meter) raise precision toward 1.

**Needs and drive hierarchy.** Every decision scores four kinds of drive:

1. **Survival drives:** hunger, thirst, body temperature, injury, and predator avoidance. Urgency climbs steeply as each gets worse.
2. **Sub-goals:** worked backward from an unmet need. Cold at night leads to wanting more heat, which leads to wanting lasting fire.
3. **Curiosity:** rewarded by learning progress, meaning a rule's predictions getting better. Things that stay unpredictable, like weather or flames, stop being interesting.
4. **Social drives:** imitation, care for kin, exchange, defense, and grievance.

Curiosity is gated by survival. Its weight is the maximum weight times the square of the person's survival surplus (0 to 1, from stored food, clean water, and shelter). A starving group does no experiments. A secure group does many. When urgency is high, survival overrides exploring.

**Memory and knowledge.** Each person holds at most 256 cause-and-effect rules and a short log of their last 64 trials.

- A rule says: for things with these perceived properties, under these conditions, this action gives this result.
- Conditions cover six control axes: temperature, pressure, airflow, cooling rate, applied voltage, and UV light.
- **On success** the rule widens to cover the new case. A property that never matters is dropped from the rule.
- **On surprise** the rule is not overwritten. The person finds the one property that differed most, narrows the old rule, and starts a sibling rule for the new result. Striking wet clay squashes it instead of flaking it, which seeds a rule about shaping soft matter.
- When the 256 slots fill, the least-used, least-useful rule is dropped.

**Decision and planning loop.** Experiments escalate through three strategies. The person's own rules unlock each one.

- **Trying things:** with few rules, apply an untried basic action (strike, rub, dunk, heat, bind) to the least-known thing nearby.
- **One-variable sweeps:** when a rule shows that one control axis changes the result, hold everything else fixed and push that axis past its tested limit. If the workspace cannot reach the target, reaching it becomes a sub-goal.
- **Working backward and cross-testing:** search own rules, up to 4 steps deep, for ways to reach the target. More heat comes from forced air, better fuel, and an enclosure. When a new capability appears, try it on one sample of every known kind of material.
- **Skill bundling:** a multi-step plan that works 5 times becomes one bundled skill, so short plans can stack into long ones.
- **Safety:** sweep scores are discounted by past pain and injury, so people learn to step back, use tongs, and build enclosures.
- **Giving up on noise:** a rule whose error stops falling after 10 trials loses interest.

**Social and cultural transmission.**

- **Watching:** a person who sees a rule work copies it at low confidence. Teaching lowers the cost of early failures.
- **Records:** once someone discovers lasting marks (stylus on wet clay, pigment on a sheet, later magnetic media), high-confidence rules can be written onto an object and read back by others.
- **Loss:** a rule held by one person and never shown or recorded dies with them.
- **Specialization:** a person fed by others stops using foraging rules, loses them, and fills those slots with craft rules.
- **Language:** a person coins a sound token while showing or pointing at something. A word is shared once at least half of nearby people resolve it to the same kind of thing. Isolated groups drift apart. Words become written glyphs once mark-making exists.
- **Social memory:** each person remembers individuals by kinship, trust, favours owed, and grievances. Its data structure and size limit are not designed yet (OQ-11).

### 5.5 Emergent Progression Gates & Capability Milestones

The gates below are measurements only. The engine never checks them to unlock anything, and villagers may reach them in any order or by a different route.

| Gate | Capability threshold | Physical prerequisite | Telemetry that detects it | Failure mode if blocked |
| :-- | :-- | :-- | :-- | :-- |
| **1** | Cutting and shelter | Hard, brittle stone fractures into edges. Low-conductivity materials hold warmth. Boiling makes foul water safe. | Sharpest made edge; first enclosed sleep; clean-water buffer | Death from exposure or sickness |
| **2** | High heat | Fuel, enclosure, and forced air together pass 1,358 K (copper melts) and 1,811 K (iron melts) | Highest sustained controlled temperature | Stuck with stone and organic materials |
| **3** | Power and electricity | A magnet moving near a coiled conductor; or two unlike conductors in a conducting fluid | Peak non-muscle power; controlled voltage and current | No machines beyond muscle |
| **4** | Computing | Purified semiconductor, controlled doping, fine patterning, and switching | Smallest repeatable feature; peak switching rate | Complexity ceiling |
| **5** | Networks | Stable clocks, signal sources, a shared medium such as wire, radio, or fiber, and storage | Longest decoded signal range; peak decoded bit rate | No long-distance communication |

## 6. Scenario Configuration, Initial Conditions & Modifiers

### 6.1 Deterministic Seeding & PRNG Architecture

- **Algorithm:** SplitMix64, from one 64-bit master world seed.
- **Stream isolation:** the master seed splits into independent streams for world generation, wildlife, weather, and one stream per person. Changing one person's decision logic never shifts the weather.

### 6.2 Scenario Definition Schema

All options are set before the run, saved with the seed, and never changed mid-run. Defaults are human-real values. Every option is checked against physical bounds before start.

| Group | Option | Default |
| :-- | :-- | :-- |
| **World** | Seed | Random |
| **World** | Climate of the drop site | Mild |
| **World** | Season at the drop | Not yet chosen |
| **Start kit** | Nothing (bare hands, no clothing, no food, no shelter), or a small cache of physical objects | Nothing |
| **Group** | 12 adults, fixed. Sex ratio is adjustable. | 6 women, 6 men |
| **Harshness** | Predator density | Human-real |
| **Harshness** | Disease strength | Human-real |
| **Harshness** | Resource richness | Human-real |
| **Harshness** | Harm from inbreeding | On |

Cache objects come with no knowledge of their use. A villager handed a blade still has to learn what it does. The contents of the cache are not yet chosen (OQ-10).

## 7. Determinism, Serialization, Save/Load & Replay

### 7.1 Determinism Engineering Rules

- **Scope:** runs must be bit-identical on Apple silicon. Other chip types are not supported.
- **Numbers:** strict IEEE-754 floating point. No fused multiply-add. All sorts use one canonical total ordering.
- **Clock:** the engine never reads the real-time clock. Variable step sizes are chosen from world state alone.
- **Iteration order:** every loop over reactions, objects, and people runs in ascending ID order.
- **Threads:** parallel jobs write to pre-allocated per-index buffers, and results are merged in ID order.
- **Graphics chip:** used for drawing only. No simulation math runs on it.

### 7.2 Snapshots, Save Files & Schema Evolution

- **Format:** each save carries a header with a schema version and the engine build it came from.
- **State hash:** the full state is hashed with BLAKE3, in a canonical little-endian layout, at regular checkpoints. The checkpoint interval is not yet set (OQ-12).
- **Save-load law:** loading a save at step T and running to T+N must give the same hash as running straight from 0 to T+N.

### 7.3 Replay & Branching ("What-If") Support

- **Replay:** a run is fully described by its seed and settings, because no interventions exist. Periodic full snapshots allow fast jumping along the timeline.
- **Forks:** the user can load any save, change one setting or constant, and continue. The result is a new run, labeled with its parent run and the change made.
- **Diagnosis:** the same fork mechanism lets the test harness reload a save from just before a stall, change one constant, and measure the difference.

## 8. Visualization, UI, Controls & Inspection Layer

### 8.1 Strict Model-View Separation

- The engine builds and runs with no dependency on drawing, windows, sound, or UI code.
- The viewer reads finished snapshots only. It never writes to simulation memory.

### 8.2 Visual Representation & Data Overlays

- **Base view:** a detailed, top-down 2D view. It is the final form of the product; there is no 3D version. The user can switch between layers above and below ground, see inside structures, and zoom from one person out to a whole region.
- **Labels:** the engine gives nothing an English name, so the viewer builds a plain description from physical properties, such as "hard sharp stone flake" or "closed heated clay chamber". The villagers' own word is shown beside it. Developer names such as "flint" sit behind a toggle. None of these labels ever reach a villager's mind.
- **Overlays (each can be switched on or off):** temperature, moisture, air quality and smoke, light, soil fertility, object condition and decay, sickness, kinship, and who knows what.

### 8.3 Deep Inspection & Causal X-Ray Tools

| Tool | Target | What it shows |
| :-- | :-- | :-- |
| **Person inspector** | One person | Body state, drives, current plan, learned rules, known words, kin, remembered individuals, recent decisions |
| **Air inspector** | The skin of one person | Single molecules of the air there, up to the skin of whoever touches them, and the warmth that flows between the two |
| **Object inspector** | One object or structure | Parts, material mix, shape, condition, joints, who made it and from what |
| **Patch inspector** | One patch of world | Air values, temperature, humidity, soil, water, what is stored or growing there |
| **Cause tracer** | Any event, object, or death | The chain of causes behind it, walked backward |
| **"How far did they get" report** | The whole run | Capability axes over time; a timeline of physical firsts such as "first sustained fire" or "first stored food lasting a winter"; a family tree; a map of who knows what. No era labels appear anywhere. |

### 8.4 Simulation Controls & Time UX

- Pause, single step, jump ahead, speed control, save, load, and fork.
- Optional auto-pause on a physical first, a stall diagnosis, or the last death.
- None of these controls changes anything in the world.

## 9. Observability, Telemetry & Autonomous Diagnostics

### 9.1 Telemetry Pipeline Architecture

- **Hot-path discipline:** no memory is allocated inside the step loop. Events go into a fixed ring buffer and are written out separately.
- **Formats:** binary column files for the time series, with a JSONL index. Crash files are binary snapshots.
- **Sampling:** one sample of the whole world is taken at a fixed interval of simulated time, about once per simulated day (OQ-12).

Each sample records how far the living population's physical reach extends. Nothing in it names an era or an invention.

| Capability axis | What is measured |
| :-- | :-- |
| **People** | Living count, births, and deaths by cause (starvation, dehydration, heat or cold, illness, animals, homicide, accident) |
| **Survival and free time** | Share of time free from urgent survival; days of stored food; days of clean water |
| **Heat and chemistry** | Highest and lowest controlled temperature; fastest and slowest controlled cooling; number of distinct mixtures made; highest purity; largest Rx gap put to use |
| **Mechanics and precision** | Sharpest made edge; smallest repeatable feature; largest working assembly; peak non-muscle power |
| **Electricity and light** | Controlled voltage and current; peak switching rate; longest decoded signal range; peak decoded bit rate; highest controlled light energy |
| **Knowledge and language** | Total distinct rules; rules lost to death; rules recorded on objects; shared vocabulary size; how well people understand each other; average sense precision |

The source text speaks of six axes but defines five groups. Counting "People" as the sixth is a proposal (OQ-13).

### 9.2 Forensic State History & Postmortem Capture

**Flight recorder.** The engine keeps the last 4,096 fine-grained events in memory: new capability records, invariant warnings, word coinages, object failures, deaths, and blocked experiments. On any invariant failure or stall, it writes those events plus the last snapshot to `repro_<seed>_<tick>.bin`.

**Stall detection.** With no eras, a stall is defined as no growth on any capability axis. Each axis is put on a log scale. Over a sliding window, the engine adds up how far each axis moved past its previous best. If that total stays under a threshold while people are still alive, the run is stalled. The window length and threshold are not yet set (OQ-12).

**Stall diagnosis.** A stalled run gets a named cause, not just a flag.

| Signature | What the telemetry shows | Likely tuning cause |
| :-- | :-- | :-- |
| **Survival trap** | Free-time share stays under 0.15 for the whole window | Foraging costs too much energy, or food spoils faster than people can learn to store it |
| **Knowledge erosion** | Rules lost to death match or exceed new rules, and nothing is recorded | Lives too short, watching distance too small, or mark-making too hard to stumble on |
| **Blind spot** | People handle magnetic or conductive matter, yet that sense stays at zero | The trigger for waking a hidden sense is set too high |
| **Stuck control axis** | Many experiments, but over 90% of plans fail on the same axis, such as temperature stuck near 1,050 K | A missing physical bridge, such as airflow not raising fire heat enough |
| **Clumsy tools** | People keep making heavy or blunt things that cost more than they return | Shaping actions lack fine grinding and pressure control |
| **Split language** | Large vocabulary, but mutual understanding under 0.20 | Words are coined faster than people agree on them |

**Stalls and extinctions stand as valid results.** The diagnosis is shown to the user. Any tuning that follows is logged, applies only to new runs, and must obey the tuning rule in section 2.3.

## 10. Performance, Memory & Scalability Budgets

### 10.1 Quantitative Performance Targets

This PRD sets no fixed cap on population or on weather detail. Every budget below is set by a benchmark on the reference machine at Milestone 0.

**Reference machine.**

| Item | Value | Source |
| :-- | :-- | :-- |
| Chip | Apple M5 Pro | Owner |
| Memory | 48 GB | Owner |
| CPU | Either 15 cores (5 super, 10 performance) or 18 cores (6 super, 12 performance). Which one this machine has is not confirmed (OQ-03). | [Macworld](https://www.macworld.com/article/3075724) |
| Graphics | 16 cores with the 15-core CPU, 20 cores with the 18-core CPU | [Macworld](https://www.macworld.com/article/3075724) |
| Memory bandwidth | Up to 307 GB/s | [Apple](https://www.apple.com/newsroom/2026/03/apple-debuts-m5-pro-and-m5-max-to-supercharge-the-most-demanding-pro-workflows/) |

**What is known before measuring.**

- Memory is not the limit on population. One person's mind is estimated at 150 to 300 KB from the data structures, so 48 GB could hold tens of thousands of fully simulated people. This is an estimate, not a measurement.
- Processing time per person and per world patch is unknown. No spec sheet answers it.

**Budgets.**

| Metric | Starting target | How the final number is set |
| :-- | :-- | :-- |
| Headless speed, small group | One simulated year per minute of real time (proposal) | Measured at Milestone 0 |
| People simulated in full | No cap | Cost per person measured at Milestone 0 |
| Fine-detail area and weather detail | No cap | Cost per patch measured at Milestone 0 |
| Peak memory | Must fit in 48 GB with room for the viewer | Measured at Milestone 0 |
| Save and load time | Not yet set | Measured at Milestone 0 |
| Viewer frame rate | Not yet set | Measured at Milestone 1 |

**Detail levels and determinism.** Detail levels are chosen from the benchmark before a run and saved with the seed. During a run they change only by fixed rules based on world state, such as where people are. They never change in response to how fast the machine is running, because that would break determinism (OQ-05).

### 10.2 Memory Layout & Concurrency Strategy

- **Minds:** fixed-size rule banks with no memory allocation while thinking.
- **Parallelism:** work is split across CPU cores by index. Each job writes to its own buffer, and results are merged in ID order.
- **Level of detail:** full detail near people; counts and coarse values far away. A region wakes to full detail by a fixed rule when people approach.
- **Summarized settlements:** a cheaper mode for far-away human settlements is a later milestone. It must conserve people, goods, and knowledge. The data design allows for it from the start.
- **Data layout:** the exact in-memory layout is chosen after the Milestone 0 benchmark.

## 11. Verification, Testing & Validation Strategy

### 11.1 Simulation Verification Pyramid

1. **Law tests:** each equation and operator is checked against a hand-worked answer.
2. **Tool-behavior fuzzer:** thousands of random objects are made and tested on cutting, heating, bending, and conducting. The directions in INV-06 must always hold.
3. **Determinism audit:** run a seed straight through; run it again with a save and reload at the halfway point; run it with 1 thread and with many. All hashes must match.
4. **Long-horizon sweeps:** many seeds and starting conditions (bare hands versus cache, varied climates) run for long spans. A run passes if it finishes with no invalid number, crash, invariant break, or memory leak.
5. **Fork replay:** load a save from just before a stall, change one constant, and measure the difference to find the root cause.
6. **Build gates:** compiler warnings are treated as errors.
7. **Viewer checks:** the 2D view is drawn off-screen and compared against saved reference frames.

The source texts sized sweeps in fixed ticks (100,000 to 10 million). At 60 ticks per second, 10 million ticks is about 46 simulated hours, so sweeps are now sized in simulated time. A v1 sweep must span at least one full generation.

### 11.2 Release Gate Matrix

| Gate | Automated check | Pass criteria | Cadence |
| :-- | :-- | :-- | :-- |
| **Every change** | Law tests, fuzzer, short determinism audit, INV-06 pairs | All pass, no warnings | Every change to the code |
| **Nightly** | Seed sweep plus fuzzing | No invariant breaks; telemetry inside healthy ranges | Nightly |
| **Milestone** | Full long-horizon sweep, benchmark, viewer checks | All budgets met and the milestone's exit criteria met | Per milestone |

**v1 pass/fail tests.** v1 is done when all of these hold:

- All conservation and realism checks (INV-01 to INV-03, INV-06, INV-07) pass on every run.
- The same seed gives the identical world across save and reload and across thread counts (INV-04).
- The no-leak audit (INV-05) shows no villager used knowledge it had not earned.
- From a bare-hands start in a mild climate, at least 1 seed in 10, and not every seed, reaches all five of:
  - sustained fire,
  - a made cutting edge,
  - an enclosed shelter,
  - food stored through a lean season,
  - a second generation reaching adulthood.

If every seed succeeds, the world is too easy or something is scripted. The 1-in-10 rate is a proposal. A sweep of 30 seeds is proposed as the minimum for judging it (OQ-14).

## 12. Data Schemas, Validation & Extensibility

### 12.1 Canonical Schema Registry

- **Material table:** 200 rows. Each row has an ID, a developer-only name, a group, and the 13 properties. Checks: hardness 0 to 10; brittleness and clarity 0 to 1; magnetic index 0 to 9; Rx and Bio between −1 and +1; fluids and gases have hardness 0. The file `materials_basis_v1.csv` passes these checks.
- **Condition rates:** per-material numbers for water uptake, decay, and corrosion. Not written yet (OQ-07).
- **Species table:** starting plants, animals, and germs with their trait ranges. Not designed yet (OQ-09).
- **Scenario file:** versioned. Unknown fields are rejected. The file format is not chosen (OQ-16).
- **Telemetry and snapshots:** each carries a schema version. Old files must load, or fail with a clear message. Migration is tested.

### 12.2 Authoring & Modding Policy

Modding is out of scope. Data tables are edited by the builder only, and every edit is validated before a run starts.

## 13. Phased Engineering Roadmap & Milestone Exit Criteria

This is the order in which the engine is built and proven. Villagers are never pushed along it. Milestone 1 is v1. Success rates for milestones 2 to 7 are not yet set (OQ-14).

| Phase | Milestone | Core deliverables | Exit criteria |
| :-- | :-- | :-- | :-- |
| **0** | **Benchmark and core engine** | Step loop with variable time steps, seeded random streams, state hashing, flight recorder, invariant checks, headless runner | Determinism audit passes on a toy world. A benchmark report gives the cost per person and per patch on the reference machine and sets the section 10 budgets. |
| **1** | **v1: bare hands to stored food** | World, materials, condition rule, air and weather, plants and animals, human bodies, germs, minds, emergent language, detailed 2D viewer with inspectors | The v1 pass/fail tests in section 11.2 |
| **2** | **Farming, taming, fired clay** | Inheritance in plants and animals proven over many generations; firing of clay | In sweeps, some seeds show planted food harvested across seasons, animals kept across generations, and fired vessels that hold liquid |
| **3** | **High heat and metal** | Enclosures, fuels, and forced air proven up to ore-melting heat; alloys; controlled cooling | Highest controlled temperature passes 1,358 K and then 1,811 K in some seeds |
| **4** | **Writing, records, summarized settlements** | Marks on objects that carry rules; cheaper mode for far-away settlements | Recorded rules outlive their authors. Summarized mode matches full simulation on a test region for people, goods, and knowledge. |
| **5** | **Mechanical power and electricity** | Non-muscle power; magnets and coils; batteries | Sustained non-muscle power and controlled voltage appear in some seeds |
| **6** | **Switching and logic** | Villager-built switches and circuits; lookup-table caches | Peak switching rate rises above zero. Cached logic matches uncached physics. |
| **7** | **Long-distance signals and networks** | Signal links over wire, radio, or fiber; channel caches | Two separate settlements exchange decoded symbols. Signal range and bit rate grow over time. |

## 14. Risk Register, Failure Modes & Open Questions

### 14.1 Deep Simulator Risk Register

| ID | Risk | Likelihood | Impact | Early detection signal | Mitigation |
| :-- | :-- | :-- | :-- | :-- | :-- |
| **RSK-01** | **Time-scale wall.** The year-per-minute target cannot be reached. | High | High | Milestone 0 benchmark | Coarser steps, event-driven thinking, smaller fine-detail area. Accept a slower target if needed. |
| **RSK-02** | **Extinction spiral.** Almost every seed dies early. | High | High | Survival rate under 1 in 10 | Audit physical constants and starting ecology. Never patch with hints or rescues. |
| **RSK-03** | **Complexity cliff.** Groups survive but stop learning after fire and stone. | High | High | Stall diagnosis fires in most seeds | One-variable sweeps, cross-testing, and skill bundling. Fork replay to find the blocking constant. |
| **RSK-04** | **Hidden tech tree.** The fixed material list, the operator list, or tuning steers villagers down human history's path. | Medium | High | No-leak audit; tuning log review | Tuning rule in section 2.3. Name caches by function. Test that other routes stay possible. |
| **RSK-05** | **Determinism creep.** Variable time steps and threads introduce run-to-run differences. | Medium | High | Hash mismatch | Determinism audit on every change. |
| **RSK-06** | **Numerical blow-up.** Ultra-thin edges or very fast reactions produce invalid numbers. | Medium | High | INV-03 fires | Step caps, guards against division by zero, smaller steps where needed. |
| **RSK-07** | **Illegibility.** With no built-in names, the observer cannot follow what is happening. | Medium | Medium | The builder cannot explain why a run ended | Descriptive labels, cause tracer, and flight recorder built early. |
| **RSK-08** | **Scope.** One builder, a very large vision. | High | High | Milestones slip or new systems appear outside section 3.1 | Hold to the milestone order and the fidelity ledger. |
| **RSK-09** | **Population ceiling.** Later milestones need more people than can be simulated in full. | Unknown until measured | High | Milestone 0 cost per person | Summarized settlements at Milestone 4. |
| **RSK-10** | **Thin society.** Memory of individuals alone may not produce trade or large-scale cooperation. | Medium | High | No exchange or shared work appears in long runs | Review the social drives and social memory design; no built-in institutions. |

### 14.2 Architecture Decision Record (ADR) Index & Open Questions

There is no ship date, so each question is tied to the milestone that needs the answer. The owner of every question is the builder.

| ID | Question | Options | Current lean | Needed by |
| :-- | :-- | :-- | :-- | :-- |
| **OQ-01** | Project name | Any | "Twelve Humans" is a placeholder | Any time |
| **OQ-02** | Order of the five pillars | As listed in 2.2, or reordered | As listed (proposed, not yet confirmed) | Milestone 0 |
| **OQ-03** | Which M5 Pro version is the reference machine | 15-core or 18-core CPU | Check "About This Mac" | Milestone 0 |
| **OQ-04** | Headless speed target | One simulated year per real minute, or slower | Year per minute, pending benchmark | Milestone 0 |
| **OQ-05** | How detail levels are chosen | Fixed before the run from the benchmark; or adjusted live to hold speed | Fixed before the run. Live adjustment by real-time speed would break determinism. | Milestone 0 |
| **OQ-06** | Number format for world positions | 32-bit floats as in the source structures; 64-bit floats; fixed-point | 32-bit floats lose precision at planet scale; lean to 64-bit or fixed-point | Milestone 0 |
| **OQ-07** | Per-material condition rates (water uptake, decay, corrosion) | Author per material; derive from existing properties | Not decided | Milestone 1 |
| **OQ-08** | Which of the 200 entries fold into per-object state | Candidates: 022, 023, 024 (states of water), 032 (cooked meat), 088 (tool steel), 184 to 187 (doped silicon), 192 (doped GaAs) | Fold those ten; decide row by row | Milestone 1 |
| **OQ-09** | Starting species: plants, animals, germs, and their traits | Not designed | Not decided | Milestone 1 |
| **OQ-10** | Start cache contents; default climate and season | Not designed | Mild climate as default | Milestone 1 |
| **OQ-11** | Social memory structure and its size limit | Not designed | Not decided | Milestone 1 |
| **OQ-12** | Unset constants: energy tolerance, checkpoint interval, sample interval, stall window, stall threshold | To be measured | Restate the source texts' tick counts in simulated time | Milestone 0 |
| **OQ-13** | The sixth capability axis | Count "People" as the sixth; or define another | Count "People" | Milestone 1 |
| **OQ-14** | v1 success rate and sweep size; rates for milestones 2 to 7 | 1 in 10 over at least 30 seeds; other | 1 in 10 over 30 seeds (proposal) | Milestone 1 |
| **OQ-15** | Planet size and fine-detail patch size | To be measured | v1 only needs one region a few tens of kilometres across | Milestone 0 |
| **OQ-16** | Scenario file format | Any versioned text format | Not decided | Milestone 0 |
| **OQ-17** | Final list of physical operators | The 21 in section 5.3, or a revised set of 15 to 25 | The 21 listed | Milestone 1 |
| **OQ-18** | Thinking cadence | On events with a ceiling of 4 per simulated second; or a constant rate | On events. A constant rate conflicts with the speed target. | Milestone 0 |
| **OQ-19** | Which materials are raw | The source says about 55 of the 200 exist at world creation but does not mark them | Mark each row raw or made | Milestone 1 |

## 15. Appendix: Reusable Specification Worksheets

### Appendix A: Pre-Implementation PRD Readiness Checklist

| Check | Status | Note |
| :-- | :-- | :-- |
| Every core pillar is ranked with explicit conflict-resolution priority | Partly | The order is proposed and awaits confirmation (OQ-02) |
| The fidelity ledger separates first-principles domains from boundary conditions | Yes | Section 3.1 |
| All hard conservation laws have numerical tolerances and automated assertions | Partly | The energy tolerance is not set (OQ-12) |
| The tick order has no circular dependencies | Yes | Section 5.1; to be proven in code at Milestone 0 |
| The determinism contract defines random-stream isolation and iteration order | Yes | Sections 6.1 and 7.1 |
| The model-view boundary allows fully headless builds and runs | Yes | Section 8.1 |
| Observability and the flight recorder are scoped into Phase 0 | Yes | Section 13 |
| Performance budgets specify exact scales and latency limits | No | By design, they are set by the Milestone 0 benchmark |
| Every milestone has quantitative, machine-verifiable exit criteria | Partly | Milestone 1 does; success rates for 2 to 7 are not set (OQ-14) |

### Appendix B: Invariant / Acceptance Test Card

**Blank card**

- **Test ID:** TST-XXX
- **Linked requirement / invariant:**
- **Scenario setup:** seed, start settings, run length in simulated time
- **Perturbation / action:**
- **Expected quantitative assertion:**
- **Diagnostic output on failure:**

**Example card**

- **Test ID:** TST-001
- **Linked requirement / invariant:** INV-04, section 7.2
- **Scenario setup:** any seed; bare-hands start; mild climate; run length T
- **Perturbation / action:** run once straight through; run again with a save and reload at T/2; run again with 1 thread and with many threads
- **Expected quantitative assertion:** all state hashes at T are bit-identical
- **Diagnostic output on failure:** the first checkpoint where the hashes differ, both snapshots at that checkpoint, and the flight recorder contents

### Appendix C: Technical Specs

The five source design texts are carried into four spec tabs, corrected to match this PRD. Each tab ends with a list of what changed from its source.

- Materials spec: the 200-material list, its groups, the property rules, and the coverage check. The rows themselves are in `materials_basis_v1.csv`.
- Objects and language spec: object data structures, tool-use math, the behavior cache, and villager language.
- Mind spec: senses, drives, rule memory, experiment strategies, and knowledge transfer.
- Test harness spec: the determinism contract, headless modes, the telemetry sample, and the stall measure.
