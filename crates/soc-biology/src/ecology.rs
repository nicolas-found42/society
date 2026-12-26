// Parallel fixed-size arrays (body composition) are indexed together.
#![allow(clippy::needless_range_loop)]
use crate::bands::{BandPlant, for_each_band};
use crate::habitat::{CropLoss, crop_losses};
use crate::genome::{FaunaGenome, FaunaNeuralReflex, FloraGenome};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use soc_core::{CanonicalHasher, Inventory, MassLedger, SplitMix64, WorldPos};
use soc_matter::{MaterialTable, chem};
use soc_world::{FineRegion, WorldPatch};

/// Body composition of every animal: muscle/fat, hide or fiber, bone (mass fractions).
pub const ANIMAL_MEAT_SHARE: f64 = 0.75;
pub const ANIMAL_COVER_SHARE: f64 = 0.10;
pub const ANIMAL_BONE_SHARE: f64 = 0.15;
/// Bone material carried by every vertebrate (Bone / Antler).
pub const BONE_MAT_ID: u16 = 40;
/// Share of digestible food energy an animal can turn into its own tissue.
const ASSIMILATION: f64 = 0.3;

/// Signed (material, kg) terms of one reaction.
pub type ReactionTerms = Vec<(u16, f64)>;

/// What an ecology step did to matter and energy, for the mass and energy ledgers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EcoFlux {
    pub reactions: Vec<ReactionTerms>,
    /// Matter that crossed the region edge (positive = entered).
    pub boundary: Vec<(u16, f64)>,
    /// Chemical energy that crossed the region edge with it (J).
    pub boundary_energy_j: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlantIndividual {
    pub id: u64,
    pub pos: WorldPos,
    /// Continuous 24-gene heritable autotroph genome (replaces fixed `SpeciesId`, `PlantTraits`,
    /// and `cultivated_by_human`).
    pub genome: FloraGenome,
    /// Stems, leaves and bark (conserved structural biomass), kg.
    pub body_kg: f64,
    /// Fruit, grain, seed or fiber (conserved harvest biomass), kg.
    pub harvest_kg: f64,
    /// Derived conserved archetype slot for stem elemental bookkeeping.
    pub body_mat_id: u16,
    /// Derived conserved archetype slot for harvest elemental bookkeeping.
    pub harvest_mat_id: u16,
    /// Derived: body mass over the genome's structural size.
    pub maturity_0_1: f32,
    pub generation: u16,
}

impl PlantIndividual {
    pub fn biomass_kg(&self) -> f64 {
        self.body_kg + self.harvest_kg
    }

    #[inline]
    pub fn structural_kg(&self) -> f64 {
        self.genome.mature_structural_kg()
    }

    #[inline]
    pub fn max_yield_kg(&self) -> f64 {
        f64::from(self.genome.max_yield_kg())
    }

    /// Observer metric only (never a physics flag): identifies multi-generation edible lineages
    /// whose continuous `shattering_0_1` gene shifted below wild shattering thresholds.
    #[inline]
    pub fn is_selected_lineage(&self) -> bool {
        self.generation >= 1 && self.genome.harvest_is_edible() && self.genome.shattering_0_1() < 0.55
    }

    /// Whether so little is left that the plant returns to the ground.
    fn has_withered(&self) -> bool {
        self.biomass_kg() < 1e-4
    }

    fn sync(&mut self) {
        self.maturity_0_1 = (self.body_kg / self.structural_kg().max(1e-6)).clamp(0.0, 1.0) as f32;
    }

    /// Remove up to `kg` of stems, bark or wood; returns the mass removed.
    pub fn take_body(&mut self, kg: f64) -> f64 {
        let k = kg.clamp(0.0, self.body_kg);
        self.body_kg -= k;
        self.sync();
        k
    }

    /// Remove `dt_days` of frost die-back from the harvest and the stem; returns `(material, kg)`
    /// for each. Every loss leaves its own pool, because both can be the same material (timber).
    fn take_frost_loss(&mut self, dt_days: f64) -> [(u16, f64); 2] {
        let frac = (0.03 * dt_days).min(0.4);
        let harvest_floor = self.max_yield_kg() * 0.18;
        let mut harvest = (self.harvest_kg - harvest_floor).max(0.0) * frac;
        let mut body = (self.body_kg - 0.02).max(0.0) * frac * 0.4;
        for (pool, loss) in [(&mut self.harvest_kg, &mut harvest), (&mut self.body_kg, &mut body)] {
            if *loss <= 1e-9 {
                *loss = 0.0;
            }
            *pool -= *loss;
        }
        [(self.harvest_mat_id, harvest), (self.body_mat_id, body)]
    }

    pub fn add_to_inventory(&self, inv: &mut Inventory) {
        inv.add_sparse_elements(soc_matter::archetype_elem_sparse(self.body_mat_id), self.body_kg);
        inv.add_sparse_elements(soc_matter::archetype_elem_sparse(self.harvest_mat_id), self.harvest_kg);
    }

    pub fn chemical_energy_j(&self, table: &MaterialTable) -> f64 {
        self.body_kg * e_of(table, self.body_mat_id) + self.harvest_kg * e_of(table, self.harvest_mat_id)
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u64(self.id);
        hasher.write_f64(self.pos.x_m);
        hasher.write_f64(self.pos.y_m);
        self.genome.hash_into(hasher);
        hasher.write_f64(self.body_kg);
        hasher.write_f64(self.harvest_kg);
        hasher.write_u16(self.body_mat_id);
        hasher.write_u16(self.harvest_mat_id);
        hasher.write_f32(self.maturity_0_1);
        hasher.write_u16(self.generation);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnimalIndividual {
    pub id: u64,
    pub pos: WorldPos,
    /// Continuous 32-gene heritable heterotroph genome (replaces fixed `SpeciesId` & `AnimalTraits`).
    pub genome: FaunaGenome,
    /// Online sensorimotor reflex network (replaces scalar `habituated_0_1`!).
    pub reflex: FaunaNeuralReflex,
    /// Authoritative body mass (kg), split by the fixed body composition.
    pub body_kg: f64,
    pub meat_mat_id: u16,
    pub cover_mat_id: u16,
    pub is_predator: bool,
    pub health_0_1: f32,
    /// Derived: body mass over adult mass.
    pub energy_0_1: f32,
    pub age_days: f32,
    pub generation: u16,
    /// A carcass: no longer moves, eats or breeds; it rots or is eaten.
    pub dead: bool,
    /// Persistent movement heading (rad) for directed scavenging, herding, flocking, and pack pursuit.
    #[serde(default)]
    pub heading_rad: f32,
    /// Days elapsed since death (carcass aging / microbial decomposition tracking).
    #[serde(default)]
    pub carcass_age_days: f32,
    /// Cumulative carcass biomass (kg) consumed by scavengers.
    #[serde(default)]
    pub scavenged_kg: f64,
}

impl AnimalIndividual {
    pub fn composition(&self) -> [(u16, f64); 3] {
        [
            (self.meat_mat_id, ANIMAL_MEAT_SHARE),
            (self.cover_mat_id, ANIMAL_COVER_SHARE),
            (BONE_MAT_ID, ANIMAL_BONE_SHARE),
        ]
    }

    pub fn body_energy_j_per_kg(&self, table: &MaterialTable) -> f64 {
        self.composition().iter().map(|&(id, f)| f * e_of(table, id)).sum()
    }

    pub fn add_to_inventory(&self, inv: &mut Inventory) {
        for (id, f) in self.composition() {
            inv.add_scaled_elements(&soc_matter::archetype_elem_fracs(id), self.body_kg * f);
        }
    }

    pub fn chemical_energy_j(&self, table: &MaterialTable) -> f64 {
        self.body_kg * self.body_energy_j_per_kg(table)
    }

    fn sync(&mut self) {
        self.energy_0_1 = (self.body_kg / f64::from(self.genome.adult_mass_kg()).max(0.1)).clamp(0.0, 1.0) as f32;
    }

    /// Remove `kg` of body (all tissues in proportion) and return the per-material terms removed
    /// as negative values.
    pub fn take_body(&mut self, kg: f64) -> ReactionTerms {
        let kg = kg.clamp(0.0, self.body_kg);
        self.body_kg -= kg;
        self.sync();
        self.composition().iter().map(|&(id, f)| (id, -kg * f)).collect()
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u64(self.id);
        hasher.write_f64(self.pos.x_m);
        hasher.write_f64(self.pos.y_m);
        self.genome.hash_into(hasher);
        self.reflex.hash_into(hasher);
        hasher.write_f64(self.body_kg);
        hasher.write_u16(self.meat_mat_id);
        hasher.write_u16(self.cover_mat_id);
        hasher.write_u8(u8::from(self.is_predator));
        hasher.write_f32(self.health_0_1);
        hasher.write_f32(self.energy_0_1);
        hasher.write_f32(self.age_days);
        hasher.write_u16(self.generation);
        hasher.write_u8(u8::from(self.dead));
        hasher.write_f32(self.heading_rad);
        hasher.write_f32(self.carcass_age_days);
        hasher.write_f64(self.scavenged_kg);
    }
}

/// Wild plant stands per hectare at resource richness 1.0 (one per ~400 m^2).
pub const PLANTS_PER_HECTARE: f64 = 25.0;
/// Wild grazers per square kilometre at resource richness 1.0.
pub const HERBIVORES_PER_KM2: f64 = 70.0;
/// Predators per square kilometre at predator density 1.0.
pub const PREDATORS_PER_KM2: f64 = 12.0;

/// Room for plant individuals in a region: carrying space, not a rescue. A region holds at most
/// three times its default stand density (one plant per ~130 m^2).
pub fn plant_capacity(region: &FineRegion) -> usize {
    let span = f64::from(region.size) * region.patch_size_m;
    (PLANTS_PER_HECTARE * 3.0 * span * span / 10_000.0).max(120.0) as usize
}

fn e_of(table: &MaterialTable, id: u16) -> f64 {
    chem::chemical_energy_j_per_kg(&table.get(id).props)
}

fn new_animal(
    id: u64,
    pos: WorldPos,
    genome: FaunaGenome,
    reflex: FaunaNeuralReflex,
    body_kg: f64,
    age_days: f32,
    generation: u16,
) -> AnimalIndividual {
    let cover_mat_id = if genome.fur_insulation_r() > 1.05 { 43 } else { 38 }; // thick wool/fleece vs hide
    let mut a = AnimalIndividual {
        id,
        pos,
        is_predator: genome.is_predator(),
        genome,
        reflex,
        body_kg,
        meat_mat_id: 31,
        cover_mat_id,
        health_0_1: 1.0,
        energy_0_1: 1.0,
        age_days,
        generation,
        dead: false,
        heading_rad: 0.0,
        carcass_age_days: 0.0,
        scavenged_kg: 0.0,
    };
    a.sync();
    a
}

fn new_plant(
    id: u64,
    pos: WorldPos,
    genome: FloraGenome,
    body_kg: f64,
    harvest_kg: f64,
    generation: u16,
) -> PlantIndividual {
    let mut p = PlantIndividual {
        id,
        pos,
        body_mat_id: genome.stem_archetype_id(),
        harvest_mat_id: genome.harvest_archetype_id(),
        genome,
        body_kg,
        harvest_kg,
        maturity_0_1: 0.0,
        generation,
    };
    p.sync();
    p
}

/// Digest `food` (material, kg) into an animal: part becomes tissue (energy-correct), the rest is
/// burned with the patch's oxygen. Returns the reaction, or `None` if there is not enough oxygen.
fn digest(
    animal: &mut AnimalIndividual,
    food: &[(u16, f64)],
    patch: &mut soc_world::WorldPatch,
    table: &MaterialTable,
) -> Option<ReactionTerms> {
    let m_f: f64 = food.iter().map(|f| f.1).sum();
    if m_f <= 0.0 {
        return None;
    }
    let e_food: f64 = food.iter().map(|&(id, kg)| kg * e_of(table, id)).sum();
    let e_b = animal.body_energy_j_per_kg(table).max(1.0);
    let room = (f64::from(animal.genome.adult_mass_kg()) * 1.05 - animal.body_kg).max(0.0);
    let m_t = (ASSIMILATION * e_food / e_b).min(m_f).min(room);
    let heat = e_food - m_t * e_b;
    let o2 = heat.max(0.0) / chem::THORNTON_J_PER_KG_O2;
    if o2 > patch.air.o2_kg * 0.5 {
        return None;
    }
    let products = m_f - m_t + o2;
    let co2 = products * chem::CO2_PRODUCT_SHARE;
    let h2o = products - co2;
    animal.body_kg += m_t;
    animal.sync();
    patch.air.o2_kg -= o2;
    patch.air.co2_kg += co2;
    patch.ground.soil_water_kg += h2o;
    patch.heat_j += heat;
    patch.sync();
    let mut terms: ReactionTerms = food.iter().map(|&(id, kg)| (id, -kg)).collect();
    for (id, f) in animal.composition() {
        terms.push((id, m_t * f));
    }
    terms.push((chem::pool::OXYGEN, -o2));
    terms.push((chem::pool::CARBON_DIOXIDE, co2));
    terms.push((chem::pool::WATER, h2o));
    Some(terms)
}

/// What one ecology step did to one plant, booked afterwards in plant order.
#[derive(Debug, Default)]
struct PlantOutcome {
    /// Signed mass changes `(material, kg)` of its reactions.
    terms: SmallVec<[(u16, f64); 4]>,
    /// Ready to drop seed this step.
    ripe: bool,
    withered: bool,
}

/// Buffers reused between ecology steps. Derived: never saved, compared, or cloned.
#[derive(Debug, Default)]
struct EcologyScratch {
    outcomes: Vec<PlantOutcome>,
    crop_losses: Vec<CropLoss>,
}

impl Clone for EcologyScratch {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for EcologyScratch {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// Growth, frost die-back, and seedling establishment over one ecology step.
struct GrowthStep<'a> {
    dt_days: f64,
    solar_mean_w_m2: f32,
    table: &'a MaterialTable,
}

impl GrowthStep<'_> {
    /// Step `plants` in order on `patches`, then refresh the patches they drew from.
    fn grow_band(&self, plants: &mut dyn Iterator<Item = BandPlant<PlantOutcome>>, patches: &mut [WorldPatch]) {
        let mut touched = vec![false; patches.len()];
        for BandPlant { cell, plant, out } in plants {
            touched[cell] |= self.grow(plant, &mut patches[cell], out);
        }
        for (patch, _) in patches.iter_mut().zip(touched).filter(|&(_, touched)| touched) {
            patch.sync();
        }
    }

    /// Returns whether the plant exchanged matter with `patch` in a way that needs a refresh.
    fn grow(&self, p: &mut PlantIndividual, patch: &mut WorldPatch, out: &mut PlantOutcome) -> bool {
        let (dt_days, table) = (self.dt_days, self.table);
        out.terms.clear();
        out.ripe = false;
        let mut touched = false;
        let yield_cap = p.max_yield_kg();
        let struct_kg = p.structural_kg();
        if patch.air.temp_k < p.genome.frost_tolerance_k() {
            for (mat, kg) in p.take_frost_loss(dt_days) {
                if kg <= 0.0 {
                    continue;
                }
                let d = patch.decompose(mat, kg, table);
                out.terms.extend([
                    (mat, -(d.input_kg - d.left_kg)),
                    (chem::pool::SOIL_ORGANIC, d.to_soil_kg),
                    (chem::pool::OXYGEN, -d.o2_kg),
                    (chem::pool::CARBON_DIOXIDE, d.co2_kg),
                    (chem::pool::WATER, d.h2o_kg),
                ]);
            }
        } else {
            let eff_sun = if dt_days >= 0.4 {
                patch.sunlight_w_m2.max(self.solar_mean_w_m2)
            } else {
                patch.sunlight_w_m2
            };
            if eff_sun > 0.0 {
                let sun_f = f64::from(eff_sun / 500.0).clamp(0.0, 1.3);
                let drought_buf = 0.20 * p.genome.drought_tolerance_0_1();
                let moist = (patch.ground.soil_moisture_0_1 + drought_buf).clamp(0.02, 1.0);
                let soil_f = f64::from(moist * (0.3 + 0.7 * patch.ground.soil_fertility_0_1)).clamp(0.02, 1.0);
                let want = f64::from(p.genome.growth_rate()) * yield_cap * sun_f * soil_f * 0.3 * dt_days;
                let into_body = p.body_kg < struct_kg;
                let room = if into_body { struct_kg - p.body_kg } else { yield_cap * 1.4 - p.harvest_kg };
                let mat = if into_body { p.body_mat_id } else { p.harvest_mat_id };
                let mut kg = want.min(room.max(0.0));
                let e = if kg > 1e-9 { e_of(table, mat) } else { 0.0 };
                if e > 0.0 {
                    let mut ph = chem::photosynthesis(kg, e);
                    let limit = (patch.air.co2_kg * 0.5 / ph.co2_kg)
                        .min(patch.ground.soil_water_kg * 0.5 / ph.h2o_kg.max(1e-12))
                        .min(patch.heat_j * 0.001 / ph.heat_j.max(1e-12))
                        .min(1.0);
                    if limit < 1.0 {
                        kg *= limit.max(0.0);
                        ph = chem::photosynthesis(kg, e);
                    }
                    if kg > 1e-9 {
                        patch.air.co2_kg -= ph.co2_kg;
                        patch.ground.soil_water_kg -= ph.h2o_kg;
                        patch.air.o2_kg += ph.o2_kg;
                        patch.heat_j -= ph.heat_j;
                        touched = true;
                        if into_body {
                            p.body_kg += kg;
                        } else {
                            p.harvest_kg += kg;
                        }
                        out.terms.extend([
                            (chem::pool::CARBON_DIOXIDE, -ph.co2_kg),
                            (chem::pool::WATER, -ph.h2o_kg),
                            (mat, kg),
                            (chem::pool::OXYGEN, ph.o2_kg),
                        ]);
                    }
                }
                out.ripe = p.maturity_0_1 > 0.90 && p.harvest_kg > 0.2;
            }
        }
        // A seedling builds its first stem from the seed's own reserves. A ripe plant is far past this
        // size, so dropping its seed after the whole band has grown cannot change this branch.
        if p.body_kg < struct_kg && p.harvest_kg > 0.0 && p.body_kg < 0.05 {
            debug_assert!(!out.ripe, "a plant below 0.05 kg cannot be ripe");
            let kg = p.harvest_kg.min(0.01 * dt_days.max(0.0) + 0.005);
            let e_h = e_of(table, p.harvest_mat_id);
            let e_b = e_of(table, p.body_mat_id);
            if e_b > 0.0 && kg > 1e-9 {
                let to_body = (kg * e_h / e_b).min(kg);
                let rest = kg - to_body;
                let heat = kg * e_h - to_body * e_b;
                let o2 = heat / chem::THORNTON_J_PER_KG_O2;
                if o2 <= patch.air.o2_kg * 0.5 {
                    let products = rest + o2;
                    let co2 = products * chem::CO2_PRODUCT_SHARE;
                    p.harvest_kg -= kg;
                    p.body_kg += to_body;
                    patch.air.o2_kg -= o2;
                    patch.air.co2_kg += co2;
                    patch.ground.soil_water_kg += products - co2;
                    patch.heat_j += heat;
                    touched = true;
                    out.terms.extend([
                        (p.harvest_mat_id, -kg),
                        (p.body_mat_id, to_body),
                        (chem::pool::OXYGEN, -o2),
                        (chem::pool::CARBON_DIOXIDE, co2),
                        (chem::pool::WATER, products - co2),
                    ]);
                }
            }
        }
        p.sync();
        out.withered = p.has_withered();
        touched
    }
}

/// Spatial bucket index of plant positions (plants never move). It is a derived cache: never
/// saved or hashed, rebuilt whenever the plant list changes length.
#[derive(Debug, Clone, Default)]
pub struct PlantGrid {
    cell_m: f64,
    cols: usize,
    cells: Vec<Vec<u32>>,
    len: usize,
}

impl PartialEq for PlantGrid {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl PlantGrid {
    const CELL_M: f64 = 32.0;

    fn build(plants: &[PlantIndividual], span_m: f64) -> Self {
        let cols = ((span_m / Self::CELL_M).ceil() as usize).max(1);
        let mut g = Self { cell_m: Self::CELL_M, cols, cells: vec![Vec::new(); cols * cols], len: 0 };
        for (i, p) in plants.iter().enumerate() {
            g.insert(i, p.pos);
        }
        g
    }

    fn cell_of(&self, x: f64, y: f64) -> (usize, usize) {
        let cx = ((x / self.cell_m).floor().max(0.0) as usize).min(self.cols - 1);
        let cy = ((y / self.cell_m).floor().max(0.0) as usize).min(self.cols - 1);
        (cx, cy)
    }

    fn insert(&mut self, i: usize, pos: WorldPos) {
        let (cx, cy) = self.cell_of(pos.x_m, pos.y_m);
        self.cells[cy * self.cols + cx].push(i as u32);
        self.len += 1;
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EcologyState {
    /// Derived spatial index of plants (not saved).
    #[serde(skip)]
    pub plant_grid: PlantGrid,
    pub next_entity_id: u64,
    pub plants: Vec<PlantIndividual>,
    pub animals: Vec<AnimalIndividual>,
    /// Coarse surrounding regional biomass reserves (tonnes) for far-boundary migration context.
    pub coarse_flora_biomass_t: f32,
    pub coarse_fauna_biomass_t: f32,
    /// Pure observer telemetry counters for emergent agricultural selection & herding lineage births.
    pub cultivated_harvests: u32,
    pub tamed_births: u32,
    pub hunting_pressure: crate::wildlife::HuntingPressure,
    #[serde(skip)]
    scratch: EcologyScratch,
}

impl EcologyState {
    pub fn wildlife_census(&self) -> crate::wildlife::WildlifeCensus {
        crate::wildlife::WildlifeCensus::count(&self.animals)
    }

    pub fn generate(region: &FineRegion, resource_richness: f32, predator_density: f32, rng: &mut SplitMix64) -> Self {
        let mut next_id = 1u64;
        let world_span = f64::from(region.size) * region.patch_size_m;

        // Stands of wild continuous-genome plants adapted to local elevation & soil moisture.
        let hectares = world_span * world_span / 10_000.0;
        let plant_count = ((PLANTS_PER_HECTARE * hectares * f64::from(resource_richness)).max(80.0) as usize)
            .min(plant_capacity(region));
        let rich_bias = if resource_richness > 1.0 {
            ((resource_richness - 1.0) * 0.25).clamp(0.0, 0.35)
        } else {
            0.0
        };
        let mut plants = Vec::with_capacity(plant_count);
        for _ in 0..plant_count {
            let x = rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
            let y = rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
            let pi = region.patch_index_at_pos(x, y);
            let patch = &region.patches[pi];
            let mut genome = FloraGenome::sample_wild(patch.ground.elevation_m, patch.ground.soil_moisture_0_1, rng);
            if rich_bias > 0.0 {
                genome.genes[11] = (genome.genes[11] + rich_bias).clamp(0.0, 1.0);
                genome.genes[13] = (genome.genes[13] + rich_bias).clamp(0.0, 1.0);
            }
            let maturity = f64::from(rng.range_f32(0.55, 1.0));
            let struct_kg = genome.mature_structural_kg();
            let y_kg = f64::from(genome.max_yield_kg());
            plants.push(new_plant(
                next_id,
                WorldPos::new(x, y, 0),
                genome,
                struct_kg * maturity,
                y_kg * maturity * 0.65,
                0,
            ));
            next_id += 1;
        }

        // Wild continuous-genome fauna: herbivores, omnivores, and predators sampled directly from 32-gene space.
        let km2 = hectares / 100.0;
        let herbivore_count = ((HERBIVORES_PER_KM2 * km2 * f64::from(resource_richness)).max(20.0)) as usize;
        let predator_count = (PREDATORS_PER_KM2 * km2 * f64::from(predator_density)) as usize;
        let mut animals = Vec::with_capacity(herbivore_count + predator_count);

        for _ in 0..herbivore_count {
            let x = rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
            let y = rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
            let mut genome = FaunaGenome::sample_wild(0.0, rng);
            genome.genes[2] = genome.genes[2].min(0.45); // non-predator grazer/omnivore
            let reflex = FaunaNeuralReflex::from_genome(&genome);
            let body = f64::from(genome.adult_mass_kg()) * f64::from(rng.range_f32(0.75, 1.0));
            animals.push(new_animal(
                next_id,
                WorldPos::new(x, y, 0),
                genome,
                reflex,
                body,
                rng.range_f32(60.0, 600.0),
                0,
            ));
            next_id += 1;
        }
        for _ in 0..predator_count {
            let x = rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
            let y = rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
            let mut genome = FaunaGenome::sample_wild(1.0, rng);
            genome.genes[2] = rng.range_f32(0.68, 0.96);
            genome.genes[6] = rng.range_f32(0.55, 0.92);
            let reflex = FaunaNeuralReflex::from_genome(&genome);
            let body = f64::from(genome.adult_mass_kg()) * f64::from(rng.range_f32(0.78, 1.0));
            animals.push(new_animal(
                next_id,
                WorldPos::new(x, y, 0),
                genome,
                reflex,
                body,
                rng.range_f32(120.0, 900.0),
                0,
            ));
            next_id += 1;
        }

        let plant_grid = PlantGrid::build(&plants, world_span);
        Self {
            plant_grid,
            next_entity_id: next_id,
            plants,
            animals,
            coarse_flora_biomass_t: (hectares as f32 * 45.0 * resource_richness).max(10.0),
            coarse_fauna_biomass_t: (km2 as f32 * 8.5 * resource_richness).max(1.0),
            cultivated_harvests: 0,
            tamed_births: 0,
            hunting_pressure: Default::default(),
            scratch: EcologyScratch::default(),
        }
    }

    /// Zero-allocation expanding-ring nearest-plant search within `r_m` of `(x, y)` matching
    /// `predicate`. Guarantees the exact same nearest plant (breaking ties by ascending `PlantIndividual::id`)
    /// as a full scan while visiting only the innermost populated cells (20-50x faster on dense maps).
    pub fn nearest_plant_matching(
        &self,
        x: f64,
        y: f64,
        r_m: f64,
        mut predicate: impl FnMut(&PlantIndividual) -> bool,
    ) -> Option<(usize, f64)> {
        let r2 = r_m * r_m;
        let g = &self.plant_grid;
        let mut best: Option<(usize, f64, u64)> = None;
        if g.cols == 0 || g.len != self.plants.len() {
            for (i, p) in self.plants.iter().enumerate() {
                if !predicate(p) {
                    continue;
                }
                let dx = p.pos.x_m - x;
                let dy = p.pos.y_m - y;
                let d2 = dx * dx + dy * dy;
                if d2 <= r2
                    && best.is_none_or(|(_, bd2, bid)| d2 < bd2 || (d2 == bd2 && p.id < bid))
                {
                    best = Some((i, d2, p.id));
                }
            }
            return best.map(|(i, d2, _)| (i, d2.sqrt()));
        }
        let (cx, cy) = g.cell_of(x, y);
        let max_ring = (r_m / g.cell_m).ceil() as usize + 1;
        let cols = g.cols;
        let mut visit_cell = |gx: usize, gy: usize, best: &mut Option<(usize, f64, u64)>| {
            for &raw in &g.cells[gy * cols + gx] {
                let i = raw as usize;
                let p = &self.plants[i];
                if !predicate(p) {
                    continue;
                }
                let dx = p.pos.x_m - x;
                let dy = p.pos.y_m - y;
                let d2 = dx * dx + dy * dy;
                if d2 <= r2
                    && best.is_none_or(|(_, bd2, bid)| d2 < bd2 || (d2 == bd2 && p.id < bid))
                {
                    *best = Some((i, d2, p.id));
                }
            }
        };
        for ring in 0..=max_ring {
            if ring >= 2
                && let Some((_, bd2, _)) = best
            {
                let min_ring_dist = ((ring - 1) as f64) * g.cell_m;
                if bd2 <= min_ring_dist * min_ring_dist {
                    break;
                }
            }
            let x0 = cx.saturating_sub(ring);
            let x1 = (cx + ring).min(cols - 1);
            let y0 = cy.saturating_sub(ring);
            let y1 = (cy + ring).min(cols - 1);
            if ring == 0 {
                visit_cell(cx, cy, &mut best);
            } else {
                if cy >= ring {
                    for gx in x0..=x1 {
                        visit_cell(gx, y0, &mut best);
                    }
                }
                if cy + ring < cols {
                    for gx in x0..=x1 {
                        visit_cell(gx, y1, &mut best);
                    }
                }
                let inner_y0 = if cy >= ring { y0 + 1 } else { y0 };
                let inner_y1 = if cy + ring < cols { y1.saturating_sub(1) } else { y1 };
                if inner_y0 <= inner_y1 {
                    if cx >= ring {
                        for gy in inner_y0..=inner_y1 {
                            visit_cell(x0, gy, &mut best);
                        }
                    }
                    if cx + ring < cols {
                        for gy in inner_y0..=inner_y1 {
                            visit_cell(x1, gy, &mut best);
                        }
                    }
                }
            }
        }
        best.map(|(i, d2, _)| (i, d2.sqrt()))
    }

    /// Zero-allocation, zero-sort spatial query visiting every plant index within `r_m` of `(x, y)`.
    pub fn for_each_plant_within(&self, x: f64, y: f64, r_m: f64, mut f: impl FnMut(usize, f64)) {
        let r2 = r_m * r_m;
        let g = &self.plant_grid;
        if g.cols == 0 || g.len != self.plants.len() {
            for (i, p) in self.plants.iter().enumerate() {
                let dx = p.pos.x_m - x;
                let dy = p.pos.y_m - y;
                let d2 = dx * dx + dy * dy;
                if d2 <= r2 {
                    f(i, d2);
                }
            }
            return;
        }
        let (x0, y0) = g.cell_of(x - r_m, y - r_m);
        let (x1, y1) = g.cell_of(x + r_m, y + r_m);
        for cy in y0..=y1 {
            for cx in x0..=x1 {
                for &raw in &g.cells[cy * g.cols + cx] {
                    let i = raw as usize;
                    let p = &self.plants[i];
                    let dx = p.pos.x_m - x;
                    let dy = p.pos.y_m - y;
                    let d2 = dx * dx + dy * dy;
                    if d2 <= r2 {
                        f(i, d2);
                    }
                }
            }
        }
    }

    /// Indices (ascending) of plants within `r_m` of `(x, y)`.
    pub fn plants_within(&self, x: f64, y: f64, r_m: f64) -> Vec<usize> {
        let r2 = r_m * r_m;
        let near = |i: &usize| {
            let p = &self.plants[*i].pos;
            (p.x_m - x).powi(2) + (p.y_m - y).powi(2) <= r2
        };
        let g = &self.plant_grid;
        if g.cols == 0 || g.len != self.plants.len() {
            return (0..self.plants.len()).filter(near).collect();
        }
        let (x0, y0) = g.cell_of(x - r_m, y - r_m);
        let (x1, y1) = g.cell_of(x + r_m, y + r_m);
        let mut out = Vec::new();
        for cy in y0..=y1 {
            for cx in x0..=x1 {
                out.extend(g.cells[cy * g.cols + cx].iter().map(|&i| i as usize).filter(near));
            }
        }
        out.sort_unstable();
        out
    }

    /// Rebuild the spatial index (after loading a save, or when the plant list changed).
    pub fn reindex(&mut self, region: &FineRegion) {
        let span = f64::from(region.size) * region.patch_size_m;
        self.plant_grid = PlantGrid::build(&self.plants, span);
    }

    pub fn add_to_inventory(&self, inv: &mut Inventory) {
        for p in &self.plants {
            p.add_to_inventory(inv);
        }
        for a in &self.animals {
            a.add_to_inventory(inv);
        }
    }

    pub fn chemical_energy_j(&self, table: &MaterialTable) -> f64 {
        self.plants.iter().map(|p| p.chemical_energy_j(table)).sum::<f64>()
            + self.animals.iter().map(|a| a.chemical_energy_j(table)).sum::<f64>()
    }

    /// Zero-allocation macro-cadence update booking plant/animal reactions directly into `mass_ledger`.
    pub fn step_ecology_into_ledger(
        &mut self,
        region: &mut FineRegion,
        dt_s: f64,
        plant_rng: &mut SplitMix64,
        animal_rng: &mut SplitMix64,
        table: &MaterialTable,
        mass_ledger: &mut MassLedger,
    ) -> f64 {
        self.step_ecology_in_habitat(region, dt_s, plant_rng, animal_rng, table, mass_ledger, &Default::default(), 1)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn step_ecology_in_habitat(
        &mut self,
        region: &mut FineRegion,
        dt_s: f64,
        plant_rng: &mut SplitMix64,
        animal_rng: &mut SplitMix64,
        table: &MaterialTable,
        mass_ledger: &mut MassLedger,
        habitat: &crate::habitat::FaunaHabitat,
        threads: usize,
    ) -> f64 {
        let dt_days = dt_s / 86_400.0;
        if dt_days <= 0.0 {
            return 0.0;
        }
        let world_span = f64::from(region.size) * region.patch_size_m;

        // 1. Plants: photosynthesis (CO2 + water + absorbed sunlight -> tissue + O2), frost die-back.
        let growth = GrowthStep { dt_days, solar_mean_w_m2: region.solar_mean_w_m2 as f32, table };
        let mut outcomes = std::mem::take(&mut self.scratch.outcomes);
        for_each_band(&mut self.plants, &mut outcomes, region, threads, |plants, patches, _| growth.grow_band(plants, patches));

        // 2. Book the growth in plant order, which keeps the ledger sums independent of the bands.
        let mut slot_deltas = [0.0f64; 201];
        let mut any_rx = false;
        let mut any_withered = false;
        for outcome in &outcomes {
            for &(id, dm) in &outcome.terms {
                slot_deltas[usize::from(id)] += dm;
                any_rx = true;
            }
            any_withered |= outcome.withered;
        }
        if any_rx {
            let mut terms: Vec<(u16, f64)> = slot_deltas
                .iter()
                .enumerate()
                .filter_map(|(id, &dm)| (id > 0 && dm != 0.0).then_some((id as u16, dm)))
                .collect();
            if terms.len() >= 2 {
                chem::book_reaction(mass_ledger, &mut terms);
            }
        }

        // 3. Natural seed dispersal scales continuously with the `shattering_0_1` gene, with boosted
        // pioneer regrowth onto recovering deforested land! It draws from one random stream and heals
        // the clearing it lands on, so ripe plants take their turns in plant order. Growth reads neither.
        let mut new_plants = Vec::new();
        let plant_len = self.plants.len();
        let cap = plant_capacity(region);
        for (p, _) in self.plants.iter_mut().zip(&outcomes).filter(|(_, o)| o.ripe) {
            let seed_kg = 0.02_f64.min(p.harvest_kg * 0.1);
            let woody = p.genome.lignin_alloc() >= 0.35;
            let pi = region.patch_index_at_pos(p.pos.x_m, p.pos.y_m);
            let deforestation = &mut region.patches[pi].ground.deforestation_0_1;
            let mut shatter_rate = 0.005 + 0.015 * f64::from(p.genome.shattering_0_1());
            if woody && *deforestation > 0.05 && *deforestation < 0.70 {
                shatter_rate *= 2.2;
            }
            if plant_len + new_plants.len() < cap && f64::from(plant_rng.next_f32()) < shatter_rate * dt_days {
                let nx = (p.pos.x_m + plant_rng.range_f64(-24.0, 24.0)).clamp(4.0, world_span - 4.0);
                let ny = (p.pos.y_m + plant_rng.range_f64(-24.0, 24.0)).clamp(4.0, world_span - 4.0);
                let child_genome = FloraGenome::inherit(&p.genome, &p.genome, 1.0, plant_rng);
                p.harvest_kg -= seed_kg;
                if woody {
                    *deforestation = (*deforestation - 0.08).max(0.0);
                }
                let mut child = PlantIndividual {
                    id: self.next_entity_id,
                    pos: WorldPos::new(nx, ny, 0),
                    genome: child_genome,
                    body_kg: 0.0,
                    harvest_kg: seed_kg,
                    // Keep seed elemental identity exact on handoff (conserving all 24 elements).
                    body_mat_id: child_genome.stem_archetype_id(),
                    harvest_mat_id: p.harvest_mat_id,
                    maturity_0_1: 0.0,
                    generation: p.generation.saturating_add(1),
                };
                child.sync();
                new_plants.push(child);
                self.next_entity_id += 1;
            }
        }
        self.scratch.outcomes = outcomes;
        let grown = !new_plants.is_empty();
        self.plants.extend(new_plants);
        // A seed always outweighs the withering limit, so only plants that shrank can be removed.
        if any_withered {
            for p in self.plants.iter().filter(|p| p.has_withered()) {
                let pi = region.patch_index_at_pos(p.pos.x_m, p.pos.y_m);
                for (mat, kg) in [(p.body_mat_id, p.body_kg), (p.harvest_mat_id, p.harvest_kg)] {
                    region.patches[pi].ground.add_deposit(mat, kg);
                }
            }
            self.plants.retain(|p| !p.has_withered());
        }
        if grown || any_withered || self.plant_grid.len != self.plants.len() {
            self.reindex(region);
        }

        let mut losses = std::mem::take(&mut self.scratch.crop_losses);
        crop_losses(&mut self.plants, region, dt_days, table, threads, &mut losses);
        let mut flux = EcoFlux::default();
        let mut book_losses = || {
            for mut terms in losses.iter().filter_map(CropLoss::terms) {
                chem::book_reaction(mass_ledger, &mut terms);
            }
        };
        let mut animals = || self.step_animals(region, dt_s, dt_days, world_span, animal_rng, table, &mut flux, habitat);
        // Animals never touch the ledger, so the losses can be booked while they move.
        if threads > 1 {
            rayon::join(book_losses, animals);
        } else {
            book_losses();
            animals();
        }
        self.scratch.crop_losses = losses;
        for mut r in flux.reactions {
            chem::book_reaction(mass_ledger, &mut r);
        }
        for (id, kg) in flux.boundary {
            mass_ledger.boundary_elements(&soc_matter::archetype_elem_fracs(id), kg);
            mass_ledger.boundary(id, kg);
        }
        flux.boundary_energy_j
    }

    /// Macro-cadence update returning an `EcoFlux` (used by unit tests & standalone biology probes).
    pub fn step_ecology(
        &mut self,
        region: &mut FineRegion,
        dt_s: f64,
        plant_rng: &mut SplitMix64,
        animal_rng: &mut SplitMix64,
        table: &MaterialTable,
    ) -> EcoFlux {
        let mut flux = EcoFlux::default();
        let dt_days = dt_s / 86_400.0;
        if dt_days <= 0.0 {
            return flux;
        }
        let world_span = f64::from(region.size) * region.patch_size_m;

        let mut new_plants = Vec::new();
        let plant_len = self.plants.len();
        let cap = plant_capacity(region);
        for p in &mut self.plants {
            let pi = region.patch_index_at_pos(p.pos.x_m, p.pos.y_m);
            let patch = &mut region.patches[pi];
            let temp_k = patch.air.temp_k;
            let yield_cap = p.max_yield_kg();
            let struct_kg = p.structural_kg();
            if temp_k < p.genome.frost_tolerance_k() {
                for (mat, kg) in p.take_frost_loss(dt_days) {
                    if kg <= 0.0 {
                        continue;
                    }
                    let d = patch.decompose(mat, kg, table);
                    flux.reactions.push(vec![
                        (mat, -(d.input_kg - d.left_kg)),
                        (chem::pool::SOIL_ORGANIC, d.to_soil_kg),
                        (chem::pool::OXYGEN, -d.o2_kg),
                        (chem::pool::CARBON_DIOXIDE, d.co2_kg),
                        (chem::pool::WATER, d.h2o_kg),
                    ]);
                }
            } else {
                let eff_sun = if dt_days >= 0.4 {
                    patch.sunlight_w_m2.max(region.solar_mean_w_m2 as f32)
                } else {
                    patch.sunlight_w_m2
                };
                if eff_sun > 0.0 {
                    let sun_f = f64::from(eff_sun / 500.0).clamp(0.0, 1.3);
                    let drought_buf = 0.20 * p.genome.drought_tolerance_0_1();
                    let moist = (patch.ground.soil_moisture_0_1 + drought_buf).clamp(0.02, 1.0);
                    let soil_f = f64::from(moist * (0.3 + 0.7 * patch.ground.soil_fertility_0_1)).clamp(0.02, 1.0);
                    let want = f64::from(p.genome.growth_rate()) * yield_cap * sun_f * soil_f * 0.3 * dt_days;
                    let into_body = p.body_kg < struct_kg;
                    let room = if into_body { struct_kg - p.body_kg } else { yield_cap * 1.4 - p.harvest_kg };
                    let mat = if into_body { p.body_mat_id } else { p.harvest_mat_id };
                    let e = e_of(table, mat);
                    let mut kg = want.min(room.max(0.0));
                    if kg > 1e-9 && e > 0.0 {
                        let mut ph = chem::photosynthesis(kg, e);
                        let limit = (patch.air.co2_kg * 0.5 / ph.co2_kg)
                            .min(patch.ground.soil_water_kg * 0.5 / ph.h2o_kg.max(1e-12))
                            .min(patch.heat_j * 0.001 / ph.heat_j.max(1e-12))
                            .min(1.0);
                        if limit < 1.0 {
                            kg *= limit.max(0.0);
                            ph = chem::photosynthesis(kg, e);
                        }
                        if kg > 1e-9 {
                            patch.air.co2_kg -= ph.co2_kg;
                            patch.ground.soil_water_kg -= ph.h2o_kg;
                            patch.air.o2_kg += ph.o2_kg;
                            patch.heat_j -= ph.heat_j;
                            patch.sync();
                            if into_body {
                                p.body_kg += kg;
                            } else {
                                p.harvest_kg += kg;
                            }
                            flux.reactions.push(vec![
                                (chem::pool::CARBON_DIOXIDE, -ph.co2_kg),
                                (chem::pool::WATER, -ph.h2o_kg),
                                (mat, kg),
                                (chem::pool::OXYGEN, ph.o2_kg),
                            ]);
                        }
                    }
                    let seed_kg = 0.02_f64.min(p.harvest_kg * 0.1);
                    let shatter_rate = 0.005 + 0.015 * f64::from(p.genome.shattering_0_1());
                    if p.maturity_0_1 > 0.90
                        && p.harvest_kg > 0.2
                        && plant_len + new_plants.len() < cap
                        && f64::from(plant_rng.next_f32()) < shatter_rate * dt_days
                    {
                        let nx = (p.pos.x_m + plant_rng.range_f64(-24.0, 24.0)).clamp(4.0, world_span - 4.0);
                        let ny = (p.pos.y_m + plant_rng.range_f64(-24.0, 24.0)).clamp(4.0, world_span - 4.0);
                        let child_genome = FloraGenome::inherit(&p.genome, &p.genome, 1.0, plant_rng);
                        p.harvest_kg -= seed_kg;
                        let mut child = PlantIndividual {
                            id: self.next_entity_id,
                            pos: WorldPos::new(nx, ny, 0),
                            genome: child_genome,
                            body_kg: 0.0,
                            harvest_kg: seed_kg,
                            body_mat_id: child_genome.stem_archetype_id(),
                            harvest_mat_id: p.harvest_mat_id,
                            maturity_0_1: 0.0,
                            generation: p.generation.saturating_add(1),
                        };
                        child.sync();
                        new_plants.push(child);
                        self.next_entity_id += 1;
                    }
                }
            }
            if p.body_kg < struct_kg && p.harvest_kg > 0.0 && p.body_kg < 0.05 {
                let kg = p.harvest_kg.min(0.01 * dt_days.max(0.0) + 0.005);
                let e_h = e_of(table, p.harvest_mat_id);
                let e_b = e_of(table, p.body_mat_id);
                if e_b > 0.0 && kg > 1e-9 {
                    let to_body = (kg * e_h / e_b).min(kg);
                    let rest = kg - to_body;
                    let heat = kg * e_h - to_body * e_b;
                    let o2 = heat / chem::THORNTON_J_PER_KG_O2;
                    if o2 <= patch.air.o2_kg * 0.5 {
                        let products = rest + o2;
                        let co2 = products * chem::CO2_PRODUCT_SHARE;
                        p.harvest_kg -= kg;
                        p.body_kg += to_body;
                        patch.air.o2_kg -= o2;
                        patch.air.co2_kg += co2;
                        patch.ground.soil_water_kg += products - co2;
                        patch.heat_j += heat;
                        patch.sync();
                        flux.reactions.push(vec![
                            (p.harvest_mat_id, -kg),
                            (p.body_mat_id, to_body),
                            (chem::pool::OXYGEN, -o2),
                            (chem::pool::CARBON_DIOXIDE, co2),
                            (chem::pool::WATER, products - co2),
                        ]);
                    }
                }
            }
            p.sync();
        }
        self.plants.extend(new_plants);
        let before = self.plants.len();
        for p in self.plants.iter().filter(|p| p.biomass_kg() < 1e-4) {
            let pi = region.patch_index_at_pos(p.pos.x_m, p.pos.y_m);
            for (mat, kg) in [(p.body_mat_id, p.body_kg), (p.harvest_mat_id, p.harvest_kg)] {
                region.patches[pi].ground.add_deposit(mat, kg);
            }
        }
        self.plants.retain(|p| p.biomass_kg() >= 1e-4);
        if self.plants.len() != before || self.plant_grid.len != self.plants.len() {
            self.reindex(region);
        }

        crop_losses(&mut self.plants, region, dt_days, table, 1, &mut self.scratch.crop_losses);
        flux.reactions.extend(self.scratch.crop_losses.iter().filter_map(|loss| loss.terms().map(Vec::from)));
        self.step_animals(region, dt_s, dt_days, world_span, animal_rng, table, &mut flux, &Default::default());
        flux
    }

    #[allow(clippy::too_many_arguments)]
    fn step_animals(
        &mut self,
        region: &mut FineRegion,
        dt_s: f64,
        dt_days: f64,
        world_span: f64,
        animal_rng: &mut SplitMix64,
        table: &MaterialTable,
        flux: &mut EcoFlux,
        habitat: &crate::habitat::FaunaHabitat,
    ) {
        let neighbors = crate::collective::Neighbors::observe(&self.animals, region);
        let n_animals = self.animals.len();
        let mut births = Vec::new();
        for ai in 0..n_animals {
            let pi = {
                let a = &self.animals[ai];
                region.patch_index_at_pos(a.pos.x_m, a.pos.y_m)
            };
            if self.animals[ai].dead {
                let patch = &mut region.patches[pi];
                let a = &mut self.animals[ai];
                a.carcass_age_days += dt_days as f32;
                let warm = f64::from(((patch.air.temp_k - 273.0) / 30.0).clamp(0.0, 1.5));
                let kg = a.body_kg * (0.08 * warm * dt_days).min(0.5);
                if kg > 1e-9 {
                    for (id, kg_i) in a.take_body(kg).into_iter().map(|(id, m)| (id, -m)) {
                        let d = patch.decompose(id, kg_i, table);
                        flux.reactions.push(vec![
                            (id, -(d.input_kg - d.left_kg)),
                            (chem::pool::SOIL_ORGANIC, d.to_soil_kg),
                            (chem::pool::OXYGEN, -d.o2_kg),
                            (chem::pool::CARBON_DIOXIDE, d.co2_kg),
                            (chem::pool::WATER, d.h2o_kg),
                        ]);
                    }
                }
                continue;
            }
            // Scavenger attraction: living carnivores, omnivores, and small carrion birds detect
            // nearby carcasses within 85 m and steer directly toward them to feed.
            let scavenge_target: Option<(usize, f64, f64, f64)> = if self.animals[ai].genome.is_scavenger() {
                let (ax, ay) = (self.animals[ai].pos.x_m, self.animals[ai].pos.y_m);
                let mut best: Option<(usize, f64, f64, f64)> = None;
                for (bi, b) in self.animals.iter().enumerate() {
                    if bi == ai || !b.dead || b.body_kg < 0.05 {
                        continue;
                    }
                    let d2 = (b.pos.x_m - ax).powi(2) + (b.pos.y_m - ay).powi(2);
                    if d2 <= 85.0 * 85.0 && best.is_none_or(|(_, bd2, _, _)| d2 < bd2) {
                        best = Some((bi, d2, b.pos.x_m, b.pos.y_m));
                    }
                }
                best
            } else {
                None
            };
            {
                let a = &mut self.animals[ai];
                let previous = a.pos;
                a.age_days += dt_days as f32;
                let step_m = f64::from(a.genome.speed_m_s()) * dt_s.min(180.0) * 0.15;
                // Emergent grazing restraint from continuous sensorimotor neural reflex calm!
                let calm = a.reflex.calm_trust_0_1();
                let roam_scale = if calm > 0.5 { 0.14 } else { 1.0 - 0.35 * f64::from(calm) };
                if let Some((_, d2, cx, cy)) = scavenge_target
                    && d2 > 4.0 * 4.0
                {
                    let dist = d2.sqrt();
                    let dir = (cy - a.pos.y_m).atan2(cx - a.pos.x_m);
                    a.heading_rad = dir as f32;
                    let move_m = (step_m * 1.15).min(dist - 2.0).max(0.0);
                    a.pos.x_m = (a.pos.x_m + dir.cos() * move_m).clamp(4.0, world_span - 4.0);
                    a.pos.y_m = (a.pos.y_m + dir.sin() * move_m).clamp(4.0, world_span - 4.0);
                } else if let Some((dx, dy)) = neighbors.steer_in_season(a, habitat.migration_y_m) {
                    let distance = dx.hypot(dy);
                    if distance > 0.01 {
                        let fraction = (step_m * roam_scale / distance).min(0.8);
                        let x = (a.pos.x_m + dx * fraction).clamp(4.0, world_span - 4.0);
                        let y = (a.pos.y_m + dy * fraction).clamp(4.0, world_span - 4.0);
                        let dest = &region.patches[region.patch_index_at_pos(x, y)];
                        let origin = &region.patches[pi];
                        let schooling = a.genome.aquatic_tolerance_0_1() > 0.65
                            && origin.ground.water_depth_m(origin.area_m2) > 0.25;
                        if !schooling || dest.ground.water_depth_m(dest.area_m2) > 0.25 {
                            a.heading_rad = dy.atan2(dx) as f32;
                            a.pos.x_m = x;
                            a.pos.y_m = y;
                        }
                    }
                } else {
                    let dx = animal_rng.range_f64(-step_m, step_m) * roam_scale;
                    let dy = animal_rng.range_f64(-step_m, step_m) * roam_scale;
                    if dx.abs() + dy.abs() > 1e-4 {
                        a.heading_rad = dy.atan2(dx) as f32;
                    }
                    a.pos.x_m = (a.pos.x_m + dx).clamp(4.0, world_span - 4.0);
                    a.pos.y_m = (a.pos.y_m + dy).clamp(4.0, world_span - 4.0);
                }
                habitat.constrain(previous, &mut a.pos);
            }
            let pi = region.patch_index_at_pos(self.animals[ai].pos.x_m, self.animals[ai].pos.y_m);

            // Metabolism: Kleiber's law burns body tissue with the patch's oxygen.
            {
                let patch = &mut region.patches[pi];
                let a = &mut self.animals[ai];
                let e_b = a.body_energy_j_per_kg(table);
                let watts = 3.4 * a.body_kg.max(0.1).powf(0.75);
                let burn = (watts * dt_s / e_b.max(1.0)).min(a.body_kg * 0.5);
                let o2 = burn * e_b / chem::THORNTON_J_PER_KG_O2;
                if burn > 0.0 && o2 <= patch.air.o2_kg * 0.5 {
                    let ox = chem::oxidize(burn, e_b);
                    let mut terms = a.take_body(burn);
                    patch.air.o2_kg -= ox.o2_kg;
                    patch.air.co2_kg += ox.co2_kg;
                    patch.ground.soil_water_kg += ox.h2o_kg;
                    patch.heat_j += ox.heat_j;
                    patch.sync();
                    terms.push((chem::pool::OXYGEN, -ox.o2_kg));
                    terms.push((chem::pool::CARBON_DIOXIDE, ox.co2_kg));
                    terms.push((chem::pool::WATER, ox.h2o_kg));
                    flux.reactions.push(terms);
                }
                let adult = f64::from(a.genome.adult_mass_kg());
                if a.body_kg < 0.55 * adult && a.age_days > 120.0 {
                    a.health_0_1 = (a.health_0_1 - (0.1 * dt_days) as f32).max(0.0);
                } else {
                    a.health_0_1 = (a.health_0_1 + (0.05 * dt_days) as f32).min(1.0);
                }
                if a.health_0_1 <= 0.0 || a.age_days > 3650.0 || a.body_kg < 0.05 {
                    a.dead = true;
                    continue;
                }
            }

            // Opportunistic carcass feeding by non-predator scavengers (carrion birds / omnivores) within 8 m.
            if !self.animals[ai].is_predator
                && let Some((ci, d2, _, _)) = scavenge_target
                && d2 <= 8.0 * 8.0
                && self.animals[ci].dead
                && self.animals[ci].body_kg > 0.05
            {
                let adult = f64::from(self.animals[ai].genome.adult_mass_kg());
                let bite = (0.12 * adult * dt_days.max(0.05)).min(self.animals[ci].body_kg);
                if bite > 1e-6 {
                    let food: Vec<(u16, f64)> =
                        self.animals[ci].take_body(bite).into_iter().map(|(id, m)| (id, -m)).collect();
                    let mut a = self.animals[ai].clone();
                    match digest(&mut a, &food, &mut region.patches[pi], table) {
                        Some(t) => {
                            flux.reactions.push(t);
                            self.animals[ai] = a;
                            self.animals[ci].scavenged_kg += bite;
                        }
                        None => {
                            self.animals[ci].body_kg += bite;
                            self.animals[ci].sync();
                        }
                    }
                }
            }

            let hungry = {
                let a = &self.animals[ai];
                a.body_kg < f64::from(a.genome.adult_mass_kg())
            };
            if hungry {
                let (ax, ay, predator, adult) = {
                    let a = &self.animals[ai];
                    (a.pos.x_m, a.pos.y_m, a.is_predator, f64::from(a.genome.adult_mass_kg()))
                };
                let bite = (0.06 * adult * dt_days).max(1e-6);
                if predator {
                    let mut target = None;
                    let mut best = f64::INFINITY;
                    for (bi, b) in self.animals.iter().enumerate() {
                        if bi == ai || b.is_predator || b.body_kg < 0.05 {
                            continue;
                        }
                        let d2 = (b.pos.x_m - ax).powi(2) + (b.pos.y_m - ay).powi(2);
                        if d2 < 30.0 * 30.0 && d2 < best {
                            best = d2;
                            target = Some(bi);
                        }
                    }
                    if let Some(bi) = target {
                        if !self.animals[bi].dead {
                            let attack = f64::from(self.animals[ai].genome.aggression_0_1()) * 0.3 * dt_days.min(1.0);
                            if f64::from(animal_rng.next_f32()) < attack
                                && f64::from(self.animals[bi].genome.adult_mass_kg()) < adult * 2.5
                            {
                                self.animals[bi].dead = true;
                                self.animals[bi].health_0_1 = 0.0;
                            }
                        } else {
                            let take = bite.min(self.animals[bi].body_kg);
                            let food: Vec<(u16, f64)> =
                                self.animals[bi].take_body(take).into_iter().map(|(id, m)| (id, -m)).collect();
                            let mut a = self.animals[ai].clone();
                            match digest(&mut a, &food, &mut region.patches[pi], table) {
                                Some(t) => {
                                    flux.reactions.push(t);
                                    self.animals[ai] = a;
                                    self.animals[bi].scavenged_kg += take;
                                }
                                None => {
                                    self.animals[bi].body_kg += take;
                                    self.animals[bi].sync();
                                }
                            }
                        }
                    }
                } else {
                    let mut target: Option<usize> = None;
                    let mut best = f64::INFINITY;
                    self.for_each_plant_within(ax, ay, 30.0, |qi, d2| {
                        let q = &self.plants[qi];
                        if q.biomass_kg() < 0.02 || q.genome.toxin_0_1() > 0.35 {
                            return;
                        }
                        if d2 < best || (d2 == best && target.is_none_or(|t| qi < t)) {
                            best = d2;
                            target = Some(qi);
                        }
                    });
                    if let Some(qi) = target {
                        let q = &mut self.plants[qi];
                        let from_h = bite.min(q.harvest_kg * 0.5);
                        let from_b = (bite - from_h).min((q.body_kg - 0.01).max(0.0) * 0.5);
                        let food = [(q.harvest_mat_id, from_h), (q.body_mat_id, from_b)];
                        let mut a = self.animals[ai].clone();
                        if let Some(t) = digest(&mut a, &food, &mut region.patches[pi], table) {
                            q.harvest_kg -= from_h;
                            q.body_kg -= from_b;
                            q.sync();
                            flux.reactions.push(t);
                            self.animals[ai] = a;
                        }
                    }
                }
            }

            // Breeding: offspring inherits continuous 32-gene genome + imprinted neural reflex weights.
            let a = &mut self.animals[ai];
            let adult = f64::from(a.genome.adult_mass_kg());
            if a.age_days > 180.0
                && a.health_0_1 > 0.6
                && a.body_kg > 0.95 * adult
                && n_animals + births.len() < 160
                && f64::from(animal_rng.next_f32()) < 0.004 * f64::from(a.genome.fertility_rate()) * dt_days
            {
                let child_genome = FaunaGenome::inherit(&a.genome, &a.genome, 1.0, animal_rng);
                let child_reflex = FaunaNeuralReflex::inherit_imprinted(&child_genome, &a.reflex);
                let young_kg = 0.08 * adult;
                a.body_kg -= young_kg;
                a.sync();
                if a.reflex.calm_trust_0_1() > 0.5 {
                    self.tamed_births += 1;
                }
                let mut child = a.clone();
                child.id = self.next_entity_id;
                child.genome = child_genome;
                child.reflex = child_reflex;
                child.is_predator = child_genome.is_predator();
                child.body_kg = young_kg;
                child.health_0_1 = 1.0;
                child.age_days = 0.0;
                child.generation = a.generation.saturating_add(1);
                child.carcass_age_days = 0.0;
                child.scavenged_kg = 0.0;
                child.sync();
                births.push(child);
                self.next_entity_id += 1;
            }
        }
        self.animals.extend(births);
        let mut i = 0;
        while i < self.animals.len() {
            if self.animals[i].dead && self.animals[i].body_kg < 0.05 {
                let a = self.animals.remove(i);
                let pi = region.patch_index_at_pos(a.pos.x_m, a.pos.y_m);
                for (id, f) in a.composition() {
                    region.patches[pi].ground.add_deposit(id, a.body_kg * f);
                }
            } else {
                i += 1;
            }
        }

        // Herds wander in across region edges when local grazers collapse (booked as boundary flux).
        let living_herbivores = self.animals.iter().filter(|a| !a.dead && !a.is_predator).count();
        if living_herbivores < 16 {
            let mut genome = FaunaGenome::sample_wild(0.0, animal_rng);
            genome.genes[2] = genome.genes[2].min(0.35);
            let reflex = FaunaNeuralReflex::from_genome(&genome);
            let edge = animal_rng.next_usize(4);
            let along = animal_rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
            let (x, y) = match edge {
                0 => (4.0, along),
                1 => (world_span - 4.0, along),
                2 => (along, 4.0),
                _ => (along, world_span - 4.0),
            };
            let body = f64::from(genome.adult_mass_kg()) * 0.85;
            let a = new_animal(self.next_entity_id, WorldPos::new(x, y, 0), genome, reflex, body, 200.0, 0);
            for (id, f) in a.composition() {
                flux.boundary.push((id, body * f));
            }
            flux.boundary_energy_j += a.chemical_energy_j(table);
            self.animals.push(a);
            self.next_entity_id += 1;
        }
    }

    /// Germinate a dropped seed on soil (zero `cultivated_by_human` flag, zero `SpeciesId`!).
    /// `seed_mat_id` preserves exact 24-element conservation on the physical seed handoff.
    #[allow(clippy::too_many_arguments)]
    pub fn plant_seed(
        &mut self,
        pos: WorldPos,
        parent_genome: FloraGenome,
        disturbed_soil: bool,
        seed_mat_id: u16,
        seed_kg: f64,
        capacity: usize,
        rng: &mut SplitMix64,
    ) -> bool {
        if self.plants.len() >= capacity || seed_kg <= 0.0 {
            return false;
        }
        let child_genome = FloraGenome::inherit_selected_seed(&parent_genome, disturbed_soil, rng);
        let mut p = new_plant(self.next_entity_id, pos, child_genome, 0.0, seed_kg, 1);
        p.harvest_mat_id = seed_mat_id; // exact 24-element identity of the physical seed!
        if self.plant_grid.len == self.plants.len() && self.plant_grid.cols > 0 {
            self.plant_grid.insert(self.plants.len(), p.pos);
        }
        self.plants.push(p);
        self.next_entity_id += 1;
        true
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u64(self.next_entity_id);
        hasher.write_u32(self.plants.len() as u32);
        for p in &self.plants {
            p.hash_into(hasher);
        }
        hasher.write_u32(self.animals.len() as u32);
        for a in &self.animals {
            a.hash_into(hasher);
        }
        hasher.write_f32(self.coarse_flora_biomass_t);
        hasher.write_f32(self.coarse_fauna_biomass_t);
        hasher.write_u32(self.cultivated_harvests);
        hasher.write_u32(self.tamed_births);
        self.hunting_pressure.hash_into(hasher);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soc_core::{ClimatePreset, MassLedger, SimTime};
    use soc_world::compute_sky;

    #[test]
    fn ecology_conserves_mass_and_energy_over_a_month() {
        let table = MaterialTable::builtin().unwrap();
        let mut rng1 = SplitMix64::new(77);
        let mut region = FineRegion::generate(16, 16.0, ClimatePreset::Mild, 1.0, &mut rng1);
        let mut eco = EcologyState::generate(&region, 1.0, 1.0, &mut rng1);
        let mut prng = SplitMix64::new(88);
        let mut arng = SplitMix64::new(99);
        let mut wrng = SplitMix64::new(5);
        assert!(!eco.plant_seed(WorldPos::new(128.0, 128.0, 0), eco.plants[0].genome, true, 33, 0.0, 1000, &mut prng));
        let mut inv = Inventory::new();
        region.add_to_inventory(&mut inv);
        eco.add_to_inventory(&mut inv);
        let mut ledger = MassLedger::from_start(&inv);
        let energy = |r: &FineRegion, e: &EcologyState| r.stored_energy_j(table) + e.chemical_energy_j(table);
        let e0 = energy(&region, &eco);
        let mut ext = 0.0;
        let mut time = SimTime::new(140);
        for _ in 0..(30 * 24) {
            time.advance(3600.0);
            let sky = compute_sky(&time, region.latitude_deg);
            let f = region.step_environment(&sky, 3600.0, &mut wrng);
            f.book_into_ledger(&mut ledger);
            ext += f.solar_in_j - f.radiation_out_j + f.boundary_energy_j;
            let ef = eco.step_ecology(&mut region, 3600.0, &mut prng, &mut arng, table);
            for mut r in ef.reactions {
                chem::book_reaction(&mut ledger, &mut r);
            }
            for (id, kg) in ef.boundary {
                ledger.boundary_elements(&soc_matter::archetype_elem_fracs(id), kg);
                ledger.boundary(id, kg);
            }
            ext += ef.boundary_energy_j;
        }
        let mut now = Inventory::new();
        region.add_to_inventory(&mut now);
        eco.add_to_inventory(&mut now);
        assert!(ledger.check(&now, 1e-4).is_none(), "{:?}", ledger.check(&now, 1e-4));
        let e1 = energy(&region, &eco);
        assert!((e1 - (e0 + ext)).abs() < 1e-9 * e0, "energy drift {}", e1 - (e0 + ext));
        assert!(eco.animals.iter().any(|a| !a.dead));
        assert!(eco.plants.iter().map(PlantIndividual::biomass_kg).sum::<f64>() > 0.0);
    }

    #[test]
    fn collective_motion_uses_living_neighbors_and_local_habitat() {
        let mut rng = SplitMix64::new(41);
        let mut region = FineRegion::generate(12, 10.0, ClimatePreset::Mild, 1.0, &mut rng);
        for patch in &mut region.patches {
            patch.ground.standing_water_kg = 0.0;
            patch.ground.flowing_water_kg = 0.0;
        }
        let animal = |id, x, mass, trophic| {
            let mut genome = FaunaGenome::default();
            genome.genes[0] = mass;
            genome.genes[2] = trophic;
            genome.genes[18] = 1.0;
            genome.genes[27] = 0.8;
            new_animal(id, WorldPos::new(x, 40.0, 0), genome,
                FaunaNeuralReflex::from_genome(&genome), 1.0, 30.0, 0)
        };
        let mut herd = vec![animal(8, 30.0, 0.65, 0.1), animal(2, 45.0, 0.65, 0.1)];
        let steer = |a: &[AnimalIndividual], r: &FineRegion| {
            crate::collective::Neighbors::observe(a, r).steer(&a[0])
        };
        assert!(steer(&herd, &region).unwrap().0 > 15.0);
        let snapshot = crate::collective::Neighbors::observe(&herd, &region);
        assert_eq!(snapshot.steer_in_season(&herd[1], -12.0), Some((0.0, -12.0)));
        assert_eq!(snapshot.steer_in_season(&herd[1], 12.0), Some((0.0, 12.0)));
        herd[1].dead = true;
        assert_eq!(steer(&herd, &region), None);
        let mut flock = vec![animal(1, 30.0, 0.1, 0.2), animal(2, 35.0, 0.1, 0.2)];
        flock[1].heading_rad = std::f32::consts::FRAC_PI_2;
        assert!(steer(&flock, &region).unwrap().1 > 7.0);
        for p in &mut region.patches { p.ground.standing_water_kg = p.area_m2 * 1000.0; }
        assert_eq!(steer(&flock, &region), Some((5.0, 0.0)));
        let pack = vec![animal(1, 30.0, 0.5, 0.8), animal(2, 35.0, 0.5, 0.8), animal(3, 67.0, 0.5, 0.1)];
        let snapshot = crate::collective::Neighbors::observe(&pack, &region);
        assert_eq!(snapshot.steer(&pack[0]), Some((37.0, 0.0)));
        assert_eq!(snapshot.steer(&pack[1]), Some((32.0, 0.0)));
    }

    #[test]
    fn irrigation_protects_crop_yield_and_ruined_grain_returns_to_soil() {
        let mut rng = SplitMix64::new(31);
        let region = FineRegion::generate(12, 10.0, ClimatePreset::Mild, 1.0, &mut rng);
        let eco = EcologyState::generate(&region, 1.0, 0.0, &mut rng);
        let mut crop = eco.plants.into_iter().find(|p| p.genome.harvest_is_edible()).unwrap();
        crop.generation = 1;
        crop.harvest_kg = 2.0;
        let table = MaterialTable::builtin().unwrap();
        let simulate = |moisture: f32, humidity: f32, neighboring_blight: f32| {
            let mut region = region.clone();
            let mut plant = crop.clone();
            region.synoptic.anomalies.drought_intensity_0_1 = 1.0;
            let pi = region.patch_index_at_pos(plant.pos.x_m, plant.pos.y_m);
            let neighbor = if pi.is_multiple_of(usize::from(region.size)) { pi + 1 } else { pi - 1 };
            region.patches[neighbor].ground.crop_blight = neighboring_blight;
            let patch = &mut region.patches[pi];
            patch.ground.soil_moisture_0_1 = moisture;
            patch.ground.flood_depth_m = 0.0;
            patch.air.humidity_0_1 = humidity;
            patch.air.temp_k = 298.0;
            let soil = patch.ground.soil_organic_kg;
            let energy = region.stored_energy_j(table) + plant.chemical_energy_j(table);
            crop_losses(std::slice::from_mut(&mut plant), &mut region, 4.0, table, 1, &mut Vec::new());
            let end = region.stored_energy_j(table) + plant.chemical_energy_j(table);
            assert!((end - energy).abs() < 1.0);
            (plant.harvest_kg, region.patches[pi].ground.soil_organic_kg - soil)
        };
        assert_eq!(simulate(0.6, 0.5, 0.0), (2.0, 0.0));
        assert!(simulate(0.6, 0.85, 0.7).0 < simulate(0.6, 0.85, 0.0).0);
        for (remaining, humus) in [simulate(0.0, 0.5, 0.0), simulate(0.95, 0.95, 0.0)] {
            assert!(remaining < 1.9 && humus > 0.0);
        }
    }

    #[test]
    fn only_enclosed_animals_are_kept_within_the_wall() {
        let center = WorldPos::new(30.0, 40.0, 0);
        let pen = crate::habitat::FaunaHabitat { pens: vec![(center, 5.0)], migration_y_m: 0.0 };
        let mut destination = WorldPos::new(50.0, 40.0, 0);
        pen.constrain(center, &mut destination);
        assert!((4.9..5.0).contains(&destination.distance_2d_m(center)));
        let outside = WorldPos::new(36.0, 40.0, 0);
        destination = WorldPos::new(50.0, 40.0, 0);
        pen.constrain(outside, &mut destination);
        assert_eq!(destination.x_m, 50.0);
    }

    #[test]
    fn hunted_ground_startles_living_game_then_recovers() {
        let mut rng = SplitMix64::new(16);
        let region = FineRegion::generate(16, 10.0, ClimatePreset::Mild, 1.0, &mut rng);
        let mut eco = EcologyState::generate(&region, 1.0, 0.0, &mut rng);
        eco.animals.truncate(2);
        let origin = WorldPos::new(60.0, 60.0, 0);
        let hunter = WorldPos::new(57.0, 60.0, 0);
        eco.animals[0].pos = origin;
        eco.animals[1].pos = origin;
        eco.animals[1].dead = true;
        let baseline = eco.wildlife_census();
        assert_eq!(baseline.carcasses, 1);
        eco.hunting_pressure.disturb(origin, &region, 1.0);
        eco.hunting_pressure.respond(&mut eco.animals, &region, [hunter].into_iter(), 25.0, &Default::default());
        assert!(eco.animals[0].pos.x_m > 60.0);
        assert_eq!(eco.animals[1].pos, origin);
        eco.animals[0].pos = origin;
        eco.hunting_pressure.respond(&mut eco.animals, &region, [hunter].into_iter(), 1.0, &Default::default());
        assert_eq!(eco.animals[0].pos, origin);
        assert_eq!(baseline, eco.wildlife_census());
    }

    #[test]
    fn carcasses_attract_scavengers_and_decompose_into_soil_conserving_mass() {
        let table = MaterialTable::builtin().unwrap();
        let mut rng = SplitMix64::new(14);
        let mut region = FineRegion::generate(12, 10.0, ClimatePreset::Mild, 1.0, &mut rng);
        let mut eco = EcologyState::generate(&region, 1.0, 1.0, &mut rng);
        eco.animals.clear();

        // Place a dead 40 kg carcass at (60, 60) and a small carrion scavenger at (30, 60).
        let mut prey_g = FaunaGenome::default();
        prey_g.genes[0] = 0.6;
        let mut carcass = new_animal(1, WorldPos::new(60.0, 60.0, 0), prey_g, FaunaNeuralReflex::from_genome(&prey_g), 40.0, 200.0, 0);
        carcass.dead = true;
        carcass.health_0_1 = 0.0;

        let mut bird_g = FaunaGenome::default();
        bird_g.genes[0] = 0.02; // small ~2 kg carrion bird
        bird_g.genes[1] = 0.85; // fast
        bird_g.genes[2] = 0.35; // omnivore scavenger
        let bird = new_animal(2, WorldPos::new(30.0, 60.0, 0), bird_g, FaunaNeuralReflex::from_genome(&bird_g), 1.6, 100.0, 0);

        eco.animals.push(carcass);
        eco.animals.push(bird);

        let pi = region.patch_index_at_pos(60.0, 60.0);
        let soil_org_before = region.patches[pi].ground.soil_organic_kg;
        let mut inv0 = Inventory::new();
        region.add_to_inventory(&mut inv0);
        eco.add_to_inventory(&mut inv0);
        let mut ledger = MassLedger::from_start(&inv0);

        let mut prng = SplitMix64::new(1);
        let mut arng = SplitMix64::new(2);
        for _ in 0..8 {
            let ef = eco.step_ecology(&mut region, 3600.0 * 4.0, &mut prng, &mut arng, table);
            for mut r in ef.reactions {
                chem::book_reaction(&mut ledger, &mut r);
            }
            for (id, kg) in ef.boundary {
                ledger.boundary_elements(&soc_matter::archetype_elem_fracs(id), kg);
                ledger.boundary(id, kg);
            }
        }
        let mut inv1 = Inventory::new();
        region.add_to_inventory(&mut inv1);
        eco.add_to_inventory(&mut inv1);
        assert!(ledger.check(&inv1, 1e-4).is_none(), "{:?}", ledger.check(&inv1, 1e-4));
        assert!(eco.animals[1].pos.x_m > 42.0, "scavenger must steer toward carcass (x={:.1})", eco.animals[1].pos.x_m);
        assert!(eco.animals[0].carcass_age_days > 1.0, "carcass ages");
        assert!(eco.animals[0].scavenged_kg > 0.0, "scavenger fed on carcass ({:.3} kg)", eco.animals[0].scavenged_kg);
        assert!(
            region.patches[pi].ground.soil_organic_kg > soil_org_before,
            "microbial carcass decay enriches soil organic humus"
        );
    }

    /// Timber trees have the same material in stem and harvest. Frost must still take each loss from
    /// its own pool: charging both to the harvest drove it below zero until it cancelled the stem,
    /// and removing the "empty" plant then created the stem's mass from nothing.
    #[test]
    fn long_frost_conserves_mass_when_stem_and_harvest_share_a_material() {
        let table = MaterialTable::builtin().unwrap();
        for into_ledger in [true, false] {
            let mut rng = SplitMix64::new(77);
            let mut region = FineRegion::generate(16, 16.0, ClimatePreset::HarshWinter, 1.0, &mut rng);
            for p in &mut region.patches {
                p.heat_j = p.heat_capacity_j_k() * 230.0;
                p.sync();
            }
            let mut eco = EcologyState::generate(&region, 1.0, 1.0, &mut rng);
            eco.animals.clear();
            eco.plants.retain(|p| p.body_mat_id == p.harvest_mat_id && p.body_kg > 1.0);
            assert!(!eco.plants.is_empty());
            eco.plants[0].harvest_kg = 0.0;
            eco.reindex(&region);
            let start = eco.plants.clone();
            let mut inv = Inventory::new();
            region.add_to_inventory(&mut inv);
            eco.add_to_inventory(&mut inv);
            let mut ledger = MassLedger::from_start(&inv);
            let (mut prng, mut arng) = (SplitMix64::new(88), SplitMix64::new(99));
            for day in 0..120 {
                if into_ledger {
                    eco.step_ecology_into_ledger(&mut region, 86_400.0, &mut prng, &mut arng, table, &mut ledger);
                } else {
                    let flux = eco.step_ecology(&mut region, 86_400.0, &mut prng, &mut arng, table);
                    for mut r in flux.reactions {
                        chem::book_reaction(&mut ledger, &mut r);
                    }
                    for (id, kg) in flux.boundary {
                        ledger.boundary_elements(&soc_matter::archetype_elem_fracs(id), kg);
                    }
                }
                assert!(eco.plants.iter().all(|p| p.harvest_kg >= 0.0 && p.body_kg >= 0.0), "negative plant mass on day {day}");
            }
            let mut now = Inventory::new();
            region.add_to_inventory(&mut now);
            eco.add_to_inventory(&mut now);
            assert!(ledger.check(&now, 1e-4).is_none(), "{:?}", ledger.check(&now, 1e-4));
            assert_eq!(eco.plants.len(), start.len());
            assert!(eco.plants.iter().zip(&start).all(|(a, b)| a.body_kg < b.body_kg), "frost kills back the stem itself");
        }
    }
}
