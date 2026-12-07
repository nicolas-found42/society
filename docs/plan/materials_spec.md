# Materials spec

The 200-material table is the official material list for the simulator. All 200 rows are in the file `materials_basis_v1.csv`, which was generated directly from the source text so that no number was retyped.

## Record format

- Every material is a fixed record of 13 numbers, measured at 293 K and 1 atm.
- The 13 properties, their units, and their ranges are in section 4.1 of the PRD tab.
- About 55 of the 200 are raw substances that exist at world creation. The other 145 or so appear only when someone applies heat, force, chemistry, or electricity to raw matter.
- Names such as "Flint" are for the builder only. Villagers and their rules never see a name or an ID.

## The ten groups

| Group | IDs | Contents |
| :-- | :-- | :-- |
| 1 | 001–020 | Lithics, earths, ceramics, and aggregates |
| 2 | 021–040 | Water, air, biological substrates, and survival feedstocks |
| 3 | 041–060 | Fibers, biopolymers, resins, paper, and carbon fuels |
| 4 | 061–080 | Raw ores, minerals, and industrial salts |
| 5 | 081–100 | Pure metals and structural alloys |
| 6 | 101–120 | Magnetic, vacuum, catalytic, and specialty metals |
| 7 | 121–140 | Acids, bases, solvents, and industrial gases |
| 8 | 141–160 | Petrochemicals, polymers, composites, and energy storage |
| 9 | 161–180 | Glasses, optics, dielectrics, and photonic media |
| 10 | 181–200 | Semiconductors, dopants, microelectronics, and networking substrates |

## Rules that act on the properties

- **Battery rule:** two conductors with different Rx, sitting in a fluid (hardness 0) whose conductivity logσe is above −1.0, give a voltage in proportion to the Rx gap.
- **Etching and refining rule:** materials with strong, opposite-sign Rx react in proportion to the Rx gap and to temperature. Examples: hydrofluoric acid etching silica; coke reducing iron ore.
- **Diode rule:** two solids with bandgap between 0.5 and 3.6 eV and opposite-sign Rx, joined, form a one-way junction.
- **Superconductor rule:** material 120 drops to zero resistance (logσe becomes 15.0) below 9.2 K.

## Coverage check

This table shows that the material list contains what each capability needs. It is a test of the list, not a path villagers must follow.

| Capability | Materials involved | How the properties allow it |
| :-- | :-- | :-- |
| Cutting and shelter | 001–040 | Flint (001) and obsidian (002) have high brittleness and hardness, so they fracture into blades. Low thermal conductivity (020, 027, 043) holds warmth. Clean water (021) versus foul water (022) makes boiling at 373 K matter. |
| High heat | 008–012, 056–059 | Tinder (029) lights wood (026). Charring gives charcoal (056) and coke (058), with about 30 MJ/kg and Rx of −0.62. Firebrick (012) holds to 2,250 K, past the melting points of copper (1,358 K) and iron (1,811 K). |
| Power and electricity | 064, 081, 101–104, 158–160 | A spinning magnet (064 or 104) near coiled copper (081) on a silicon-steel core (101) gives power. Materials 112, 157, 159, and 160 allow portable cells. |
| Computing | 124, 139, 164, 169–171, 177–178, 181–196 | Quartz sand (016) and coke (058) give raw silicon (181). Silane refining (139) gives pure crystal (183). Masks (164), photoresist (177), etchants (124, 140), and dopants (188, 189) build switching gates. |
| Networks | 105, 165–167, 173, 191–194, 197–199 | Quartz crystal (173) sets clocks. Materials 191–193 and 199 drive radio. Lasers (194) send light through fiber (165, 166), boosted by 167. Platters (197) or memory arrays (198) store state. |

## Changes from the source texts

1. **The 200-row list replaces the earlier advice to use 20 to 30 archetype materials.**
2. **Ten entries are candidates to fold into per-object state**, because they are a processed state of another entry rather than a different substance. The CSV flags them. The decision is open (OQ-08).

   | Entry | Would fold into | Why |
   | :-- | :-- | :-- |
   | 022 Foul water | 021 Clean water | It is water with a microbe load |
   | 023 Water ice, 024 Steam | 021 Clean water | They are phases of water |
   | 032 Cooked meat | 031 Raw meat | It is meat after heat-driven chemical change |
   | 088 Hardened tool steel | 087 Mild steel | It is steel after fast cooling |
   | 184–187 Doped silicon | 183 Pure crystal silicon | They are silicon with a dopant shift |
   | 192 N-type GaAs | 191 Intrinsic GaAs | It is GaAs with a dopant shift |
3. **Condition values are new.** Moisture, temperature history, microbe load, and chemical change live on each object, not in this table. The per-material rates that drive them are not written yet (OQ-07).
4. **Raw versus made is not marked per row** in the source (OQ-19).
