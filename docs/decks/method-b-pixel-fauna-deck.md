# Method B Fauna
KICKER: SOCIETY VIEWER · VISUAL ARCHITECTURE
TAG: RUST · METHOD B · 1:1 PIXELS
BADGE: VERIFIED IN SOC-VIEWER | accent
SUBTITLE: Verbatim humanbox humans, 32 baseline animals, and a generator for 5 new real-life species.
META: SOCIETY WORKSPACE · CRATES/SOC-VIEWER · 2026-12-08
SOURCE: 1homsi/thehumanbox (MIT) | https://github.com/1homsi/thehumanbox
NOTES: Executive visual briefing covering Society's Method B sprite overhaul: verbatim humanbox people.png, 32 imported real-life animals, and a deterministic Rust pixel generator synthesizing Moose, American Bison, River Otter, Giraffe, and Black Rhinoceros.

---

KICKER: CONTENTS
# Deck Roadmap
AGENDA:
NOTES: Click any section row to jump directly to verbatim human adoption, the 32-animal baseline, the 5-animal generator, individual animal plates, or live society-viewer verification.

---

KICKER: SECTION 01
# Verbatim Humanbox Foundation
SUBTITLE: Adopting people.png verbatim with zero procedural human shapes and importing all 32 real-life pixel animals.
NOTES: Section 1 establishes the MIT-licensed starting point from 1homsi/thehumanbox embedded directly into crates/soc-viewer.

---

KICKER: VERBATIM HUMANS
# Zero procedural shapes on people
LAYOUT: list
- Embeds thehumanbox people.png (1280x1920 RGBA) verbatim via include_bytes! under MIT attribution.
- Maps HumanAgent sex, age stage, FNV-1a appearance, and SkinZone clothing era directly to 32x32 cells.
- Blits at strict integer nearest-neighbor scale (1x, 2x, 3x) anchored at row 25 over flat contact shadows.
STAT: 2,400 | VERBATIM CELLS
STAT: 0 | PROCEDURAL LIMBS
IMG: assets/plate_humanbox_people_verbatim.png
SOURCE: thehumanbox people.png (MIT) | https://github.com/1homsi/thehumanbox/blob/main/apps/web/public/sprites/people/people.png
NOTES: No circles, capsules, or procedural limb rigging are drawn for humans. Every visible citizen pixel comes verbatim from thehumanbox's 40x60 atlas across all 5 ages and 5 clothing eras.

---

KICKER: ANIMAL STARTING POINT
# 32 real-life humanbox animals imported
LAYOUT: list
- Imports 8 fauna-layout grids and 24 animated pixel-fauna animals (excluding 5 monsters).
- Normalizes every sprite to right-facing with horizontal flips, 2-frame strides, and shadows.
- Maps continuous 32-gene FaunaGenome traits without fixed species enums in soc-biology.
STAT: 32 | BASELINE SPECIES
STAT: 37 | TOTAL CATALOG
IMG: assets/plate_humanbox_32_fauna.png
SOURCE: thehumanbox pixel-fauna.ts (MIT) | https://github.com/1homsi/thehumanbox/blob/main/apps/web/src/game/render/pixel-fauna.ts
NOTES: All 32 real-life animals from thehumanbox form the starting foundation in crates/soc-viewer/src/sprites.rs and remain faithful to its warm earthy palette and 1px INK outlines.

---

KICKER: SECTION 02
# Five-Animal Pixel Generator
SUBTITLE: Palette-locked Rust generator extending thehumanbox grammar to 5 new real-life species absent from both repos.
NOTES: Section 2 explains crates/soc-viewer/src/fauna_gen.rs and previews all 5 newly synthesized real-life species together.

---

KICKER: GENERATOR ARCHITECTURE
# Three deterministic pixel-art stages
LAYOUT: list
- Stage 1 rasterizes anatomical hulls, appendages, and separated legs on a BlueprintCanvas.
- Stage 2 applies automatic north-west 3-tone shading locked to thehumanbox palette ramps.
- Stage 3 wraps interiors in a 4-connected warm INK (#2B2117) outline with stride frames.
STAT: 5 | NEW REAL ANIMALS
STAT: 100% | PALETTE LOCKED
IMG: assets/plate_generator_pipeline.png
NOTES: Because every pixel symbol must exist in humanbox_pixel_color(), off-palette colors and muddy anti-aliased edges are impossible by construction and checked by unit tests.

---

KICKER: GENERATED ROSTER
# Five silhouettes across four biomes
LAYOUT: list
- Synthesizes Moose, American Bison, River Otter, Giraffe, and Black Rhinoceros.
- Zero overlap with the 32 base species; every animal reads cleanly by silhouette at map scale.
- Shares pixel density, top-left lighting, and warm ink weight with verbatim people.png.
STAT: 0 | BASE OVERLAP
STAT: 12 | GENERATED FRAMES
IMG: assets/plate_hero_5_generated.png
NOTES: Side-by-side scale diorama rendered directly by compiled society-viewer using the same muted grass and freshwater palette as thehumanbox.

---

KICKER: SECTION 03
# Generated Real-Life Animal Showcase
SUBTITLE: High-zoom 1:1 pixel plates, animation frames, scale references, and continuous FaunaGenome anchors.
NOTES: Section 3 presents each of the 5 newly generated real-life species on its own dedicated plate with verbatim human scale reference and walk/stride/rest frames.

---

KICKER: GENERATED ANIMAL 1 / 5
# Moose — Alces alces
LAYOUT: list
- Boreal forest and cold-wetland megafauna browser (350-420 kg), distinct from humanbox's small deer.
- Palmate shovel antlers, humped dark shoulders, bell muzzle, and separated pale stilt legs.
- Emits 3 deterministic frames: walk, stride, and folded-leg resting pose.
STAT: 16x14 | PIXEL BOUNDS
STAT: 3 | ANIMATION FRAMES
IMG: assets/plate_gen_moose.png
NOTES: Continuous genome anchor: mass 380 kg, cold_tolerance 0.90, limb_aspect 0.88, horn_alloc 0.94.

---

KICKER: GENERATED ANIMAL 2 / 5
# American Bison — Bison bison
LAYOUT: list
- Temperate steppe herd megafauna (360-420 kg), contrasting against humanbox's spotted dairy cattle.
- Massive shaggy dark forequarter cape, lighter brown hindquarters, bearded throat, and pale curved horns.
- Emits 3 deterministic frames including a lowered-head grazing posture for steppe herds.
STAT: 16x11 | PIXEL BOUNDS
STAT: 3 | ANIMATION FRAMES
IMG: assets/plate_gen_bison.png
NOTES: Continuous genome anchor: mass 400 kg, fur_insulation 0.88, cold_tolerance 0.82, horn_alloc 0.78.

---

KICKER: GENERATED ANIMAL 3 / 5
# River Otter — Lontra canadensis
LAYOUT: list
- Freshwater riverbank semi-aquatic hunter (8-14 kg) bridging land mammals and river fish.
- Arched chestnut mustelid body, bright cream throat marker, tiny ear, webbed paws, and rudder tail.
- Emits 2 brisk scurry frames matched to high aquatic-tolerance heterotroph genomes.
STAT: 15x7 | PIXEL BOUNDS
STAT: 0.92 | AQUATIC ANCHOR
IMG: assets/plate_gen_otter.png
NOTES: Continuous genome anchor: mass 11 kg, carnivory 0.78, aquatic 0.92, limb_aspect 0.22.

---

KICKER: GENERATED ANIMAL 4 / 5
# Giraffe — Giraffa camelopardalis
LAYOUT: list
- Warm savanna canopy browser (360-420 kg) adding the tallest vertical silhouette in the 37-species catalog.
- Reticulated golden-ochre hide, dark neck mane, twin ossicones, sloping back, and separated stilt legs.
- Emits 2 alternating walk frames that stay immediately legible even at 3x settlement zoom.
STAT: 13x17 | PIXEL BOUNDS
STAT: 0.98 | LIMB ASPECT
IMG: assets/plate_gen_giraffe.png
NOTES: Continuous genome anchor: mass 390 kg, carnivory 0.02, limb_aspect 0.98, coat_lightness 0.82.

---

KICKER: GENERATED ANIMAL 5 / 5
# Black Rhinoceros — Diceros bicornis
LAYOUT: list
- Warm savanna armored megafauna (380-420 kg) complementing elephants with a dual-horn silhouette.
- Slate-grey ROCK ramp hide with dermal plate creases, curved nasal horn, rear horn, and pillar legs.
- Emits 2 heavy-stride walk frames with crisp top-left highlights and zero gradients.
STAT: 16x10 | PIXEL BOUNDS
STAT: 0.96 | HORN ALLOC
IMG: assets/plate_gen_rhino.png
NOTES: Continuous genome anchor: mass 410 kg, fur_insulation 0.12, limb_aspect 0.30, horn_alloc 0.96.

---

KICKER: SECTION 04
# Live Integration & Verification
SUBTITLE: Running verbatim Method B rendering inside society-viewer with bit-identical simulation determinism.
NOTES: Section 4 confirms end-to-end integration inside society-viewer and workspace verification gates.

---

KICKER: LIVE RENDER VERIFICATION
# Method B live inside society-viewer
LAYOUT: list
- Replaces 305 lines of procedural overhead capsules with Y-sorted verbatim people.png and 37 pixel fauna.
- Preserves INV-04 determinism and passes clippy and workspace release tests with zero warnings.
- Keeps acoustic arcs, CPC phonetic badges, and 2D Person anatomy schematics crisp alongside pixel sprites.
STAT: 37 | PIXEL SPECIES
STAT: 0 | CLIPPY WARNINGS
IMG: assets/plate_live_society_method_b.png
NOTES: Real 2720x1720 live GUI framebuffer captured directly from society-viewer --start-running --zoom-tier 3 --screenshot-and-exit.
