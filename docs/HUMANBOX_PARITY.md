# Humanbox simulation coverage

This comparison covers the 18 groups in the December 8 Antigravity handoff. The reference is [Humanbox at 4f089554](https://github.com/1homsi/thehumanbox/tree/4f089554/crates/sim-core). Society implements these behaviors through its own geography, materials, organisms and motor actions. Technology progression and player interventions are outside this comparison.

The checks below use controlled starting conditions where ordinary play would depend on chance. A passing ferry crossing establishes how people and cargo move once a suitable hull exists. It gives no estimate of how often an unassisted population will build that hull.

| Group | What to observe | Verification |
| --- | --- | --- |
| 01 · Surface ice | A shallow shore freezes, supports travel, and thaws at a different threshold. | The hydrology test follows the same shore through freezing and melting and balances heat. |
| 02 · Drought and heat | Persistent dry spells and heat waves draw down water. Rain hastens recovery. | The atmosphere tests compare exposed and relieved ground and account for water and heat. |
| 03 · Lava and floods | Erupted rock flows downhill and cools. Receding floodwater enriches soil with silt. | The hazards tests follow rock and sediment and check conservation. |
| 04 · Pollution | Combustion and lava produce smog. Canopies clear it, polluted rain acidifies soil, and volcanic ash affects nearby ground. | The hazards tests compare canopy clearance, soil recovery and ash deposition outside the vent. |
| 05 · Sky | Moon phase, eclipses, meteor showers and auroras follow the sky clock. Rare meteorite iron enters through the boundary ledger. | Sky tests sample seasons and alignments. The regional environment books iron deposited during a shower. |
| 06 · Land memory | Heavy use exhausts soil, fallow patches recover, and woody pioneers recolonize cleared land. | A controlled harvest and fallow interval exercises soil recovery. Recolonization also requires viable woody seed nearby. |
| 07 · Structures | Material, exposure and condition determine damage. A repair takes solid matter from a nearby worker. | The structural test compares stone and wood and balances the material and energy of a repair. |
| 08 · Carcasses | Bodies retain matter after death. Scavengers feed on them and decomposition returns nutrients to the soil. | The carcass test follows an animal through scavenging and decomposition. |
| 09 · Animal groups | Herds follow neighbors and move seasonally. Packs share a prey direction, flocks align headings, and shoals cluster in water. | The collective-motion test changes phenotype, neighbors, season and habitat. |
| 10 · Hunting pressure | Recent hunting increases local flight behavior. The effect fades. A census counts living wildlife and carcasses separately. | The hunting test compares disturbed and recovered ground. A headless run prints the final census. |
| 11 · Fields and livestock | Seeds can grow on disturbed ground. A vessel supplies water, nearby blighted fields increase crop loss, and an intact perimeter confines animals. | Matched crops experience dry, watered or saturated ground. The tests compare neighboring blight, returned nutrients and enclosure boundaries. The physics lab also exercises diversion through a channel. |
| 12 · Movement | People separate when crowded, route around blocked ground, and pay for the distance they travel. | Route tests exercise an obstructed diagonal, an unreachable destination and people starting in the same position. |
| 13 · Temperament and memory | Inherited sensitivity changes reactions. Nearby distress affects arousal. Witnessing a loss leaves a memory that can consolidate during rest and affect later choices. | The affect test compares resting and awake agents after the same loss and checks the later response. |
| 14 · Households | Familiar adults can bond, a guardian supports an orphan, displaced people join known hosts, and a witness can mark a grave with a stone. Dusk gatherings reinforce familiarity. The chronicle records winter exposure. | Household and gathering tests exercise proximity, contact, guardianship, reuse of a real stone, and a real shelter. The two-band run also produces household and winter entries. |
| 15 · Land transport | Traffic wears paths, intact beams support crossings, a rotating axle bears a load, and parallel rails guide carts within their common span. | A walking test compares the same river with and without a deck. Object tests change joint mobility, span, rail alignment and starting position. |
| 16 · Water transport | Displacement and draft limit hull loads. A ferry carries passengers and goods to shore and can take a return trip. A used landing with a sound quay counts as a port. A hungry person can catch small reachable aquatic fauna. | The ferry test checks disembarkation, cargo, the quay, the return trip and an inverted hull. The grasp test compares aquatic and terrestrial traits. |
| 17 · Settlements and exchange | Population and occupied homes set tiers. Census records vacancy, reuse and inequality. Hunger and uneven holdings affect unrest. Gifts, barter and theft move actual goods. | Civic tests check owners before and after transfers, total matter and energy, first occupation vs. reuse, and Gini with propertyless residents. |
| 18 · Bands | Occupancy establishes territory. Cross-border taking raises weariness, a truce interrupts further raids, and reciprocal exchanges can link allied bands into federations. | Civic tests exercise three raids, refusal during a truce, elapsed treaty time, and a three-band federation. The CLI exposes the chronological record. |

## Reproduce

Run from the repository root. The full test suite includes the mechanism tests and the viewer's 12 offscreen reference frames.

```sh
cargo test --release --workspace
cargo clippy --workspace --all-targets
python3 scripts/check_docs.py
cargo build --release --workspace
target/release/society-cli physics-lab
target/release/society-cli determinism-audit --seed 42 --steps 200 --threads 18
target/release/society-cli benchmark --grid-size 64 --threads 18 --days 90
target/release/society-cli benchmark --grid-size 64 --threads 18 --days 365
target/release/society-cli benchmark --grid-size 64 --threads 18 --founders 500 --days 12
target/release/society-cli run --preset two_bands --seed 42 --days 365 --threads 18 --chronicle
```

A benchmark row reports its initial founders and final living population. The chronicle retains up to 4,096 recent events. Save schema 7 persists the additional world, household and band state. Earlier saves require the matching engine revision.
