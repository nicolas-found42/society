# Twelve Humans system architecture

These eight diagrams trace the Rust implementation at [`23a9ced`](https://github.com/nicolas-found42/society/tree/23a9cedc5755967e34102bf3a7dd8b04dcb74a45). Start with runtime ownership, then follow one tick into the physical and cognitive systems. The last sheet gives the exact direct Cargo dependencies.

- [One world, two ways to run it](#01-system-map)
- [Inside one master tick](#02-master-tick)
- [Where matter and energy go](#03-physical-world)
- [How experience becomes a rule](#04-agent-mind)
- [How an assembly becomes a signal link](#05-physical-operators)
- [Life at two resolutions](#06-life-and-settlements)
- [Observing and replaying a run](#07-observation-and-replay)
- [The workspace dependency graph](#08-crate-dependencies)

<a id="01-system-map"></a>

## One world, two ways to run it

A scenario or save supplies a run. The CLI drives the engine in process. The desktop UI exchanges observer commands and immutable snapshots with its worker. The engine coordinates six libraries and produces measurements and saves.

![One world, two ways to run it](01-system-map.svg)

Implementation · [Simulation::new](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-sim/src/engine.rs#L271) · [CLI entry](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-cli/src/main.rs#L117) · [viewer entry](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-viewer/src/main.rs#L393) · [controller](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-viewer/src/controller.rs#L36)

<a id="02-master-tick"></a>

## Inside one master tick

Stages 1 and 2 update the sky and environment. Stages 3, 4 and 5 repeat in action slots of at most 600 seconds. Stage 6 advances life and structures. Stage 7 checks numeric validity, conservation and knowledge, and periodically samples the world.

![Inside one master tick](02-master-tick.svg)

Implementation · [choose_cadence](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-sim/src/engine.rs#L589) · [step_with_dt](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-sim/src/engine.rs#L624) · [stage 4](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-sim/src/engine.rs#L1319) · [stage 7](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-sim/src/engine.rs#L1901)

<a id="03-physical-world"></a>

## Where matter and energy go

Patches, organisms, object parts and bodies hold material and energy. A transfer moves existing matter. Reactions change material identities. Boundary flux changes the regional total. The conservation check sums active and summarized stores and compares them with the ledger.

![Where matter and energy go](03-physical-world.svg)

Implementation · [physical parts](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-objects/src/part.rs#L109) · [drink operator](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-sim/src/operators/survival.rs#L270) · [ledgers](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-core/src/ledger.rs#L1) · [conservation](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-sim/src/engine.rs#L1850)

<a id="04-agent-mind"></a>

## How experience becomes a rule

A sensory profile masks an object into a ten-channel observation. The mind uses drives, context, learned rules and an agent RNG to produce an intention. Serial operator execution yields an outcome. Learning revises a rule bank that feeds the next decision and can spread by observation, speech or an incised record.

![How experience becomes a rule](04-agent-mind.svg)

Implementation · [senses](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-mind/src/senses.rs#L93) · [decision policy](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-mind/src/mind.rs#L158) · [resolve & learn](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-sim/src/engine.rs#L1395) · [social operators](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-sim/src/operators/social.rs#L15)

<a id="05-physical-operators"></a>

## How an assembly becomes a signal link

Mechanical, thermal, chemical and electromagnetic operators change parts and patches. A modeled cell and joined semiconductor can produce a switch. Stable transitions activate a lookup cache. A lexicon token, a powered sender and a suitably equipped distant settlement are required to record a decoded signal. This diagram follows the implemented prerequisites.

![How an assembly becomes a signal link](05-physical-operators.svg)

Implementation · [operator dispatch](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-sim/src/operators/mod.rs#L68) · [junction](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-sim/src/operators/electromagnetic.rs#L259) · [radio link](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-sim/src/operators/electromagnetic.rs#L363) · [cache validity](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-objects/src/cache.rs#L80)

<a id="06-life-and-settlements"></a>

## Life at two resolutions

The world pairs a 64 × 32 CoarsePlanet with an N × N FineRegion. The full model couples local patches, individual plants and animals, and human bodies. An explicit summarize_group call transfers selected people, carried goods and nearby loose objects into a settlement. It steps bodies and consumes supplies on the macro clock. Expansion returns those same people and goods to full simulation.

![Life at two resolutions](06-life-and-settlements.svg)

Implementation · [ecology](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-ecology/src/ecology.rs#L426) · [body stage](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-sim/src/engine.rs#L929) · [summarize / expand](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-sim/src/engine.rs#L410) · [settlement step](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-sim/src/settlement.rs#L80)

<a id="07-observation-and-replay"></a>

## Observing and replaying a run

The viewer sends observer commands to its background worker and receives cloned simulation snapshots. Daily samples, the ring recorder and the parent-linked causal log serve different readers. SaveFile v2 validates the schema, hash, tick and seed on load. Forks record parent lineage. A CLI audit compares straight, reloaded and parallel executions.

![Observing and replaying a run](07-observation-and-replay.svg)

Implementation · [viewer worker](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-viewer/src/controller.rs#L90) · [telemetry](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-sim/src/telemetry.rs#L58) · [SaveFile](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-sim/src/save.rs#L42) · [determinism audit](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-cli/src/main.rs#L406)

<a id="08-crate-dependencies"></a>

## The workspace dependency graph

The direct dependency matrix includes all nine workspace crates and their package dependencies. Both binaries depend on core, materials, objects and sim. Sim depends on all six domain libraries. There are no cycles among the workspace crates.

![The workspace dependency graph](08-crate-dependencies.svg)

Implementation · [workspace manifest](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/Cargo.toml#L1) · [th-sim manifest](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-sim/Cargo.toml) · [th-cli manifest](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-cli/Cargo.toml) · [th-viewer manifest](https://github.com/nicolas-found42/society/blob/23a9cedc5755967e34102bf3a7dd8b04dcb74a45/crates/th-viewer/Cargo.toml)

| Crate | Direct workspace dependencies |
| --- | --- |
| `th-core` | None |
| `th-materials` | `th-core` |
| `th-objects` | `th-core`, `th-materials` |
| `th-world` | `th-core`, `th-materials`, `th-objects` |
| `th-ecology` | `th-core`, `th-materials`, `th-world` |
| `th-mind` | `th-core`, `th-materials` |
| `th-sim` | `th-core`, `th-materials`, `th-objects`, `th-world`, `th-ecology`, `th-mind` |
| `th-cli` | `th-core`, `th-materials`, `th-objects`, `th-sim` |
| `th-viewer` | `th-core`, `th-materials`, `th-objects`, `th-sim` |
