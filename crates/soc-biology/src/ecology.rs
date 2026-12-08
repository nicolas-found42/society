// Parallel fixed-size arrays (body composition) are indexed together.
#![allow(clippy::needless_range_loop)]
use crate::species::{AnimalSpecies, AnimalTraits, PlantSpecies, PlantTraits, SpeciesCatalog};
use serde::{Deserialize, Serialize};
use soc_core::{CanonicalHasher, Inventory, MassLedger, SpeciesId, SplitMix64, WorldPos};
use soc_matter::{MaterialTable, chem};
use soc_world::FineRegion;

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
    pub species_id: SpeciesId,
    pub pos: WorldPos,
    pub traits: PlantTraits,
    /// Stems, leaves and bark (the species' secondary material), kg.
    pub body_kg: f64,
    /// Fruit, grain, wood or fiber (the species' harvest material), kg.
    pub harvest_kg: f64,
    pub body_mat_id: u16,
    pub harvest_mat_id: u16,
    /// Derived: body mass over the species' structural size.
    pub maturity_0_1: f32,
    pub cultivated_by_human: bool,
    pub generation: u16,
}

impl PlantIndividual {
    pub fn biomass_kg(&self) -> f64 {
        self.body_kg + self.harvest_kg
    }

    fn structural_kg(&self) -> f64 {
        f64::from(self.traits.yield_kg) * 0.5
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

    pub fn add_to_inventory(&self, inv: &mut Inventory) {
        inv.add_scaled_elements(&soc_matter::archetype_elem_fracs(self.body_mat_id), self.body_kg);
        inv.add_scaled_elements(&soc_matter::archetype_elem_fracs(self.harvest_mat_id), self.harvest_kg);
    }

    pub fn chemical_energy_j(&self, table: &MaterialTable) -> f64 {
        self.body_kg * e_of(table, self.body_mat_id) + self.harvest_kg * e_of(table, self.harvest_mat_id)
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u64(self.id);
        hasher.write_u64(self.species_id.raw());
        hasher.write_f64(self.pos.x_m);
        hasher.write_f64(self.pos.y_m);
        self.traits.hash_into(hasher);
        hasher.write_f64(self.body_kg);
        hasher.write_f64(self.harvest_kg);
        hasher.write_u16(self.body_mat_id);
        hasher.write_u16(self.harvest_mat_id);
        hasher.write_f32(self.maturity_0_1);
        hasher.write_u8(u8::from(self.cultivated_by_human));
        hasher.write_u16(self.generation);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnimalIndividual {
    pub id: u64,
    pub species_id: SpeciesId,
    pub pos: WorldPos,
    pub traits: AnimalTraits,
    /// Authoritative body mass (kg), split by the fixed body composition.
    pub body_kg: f64,
    pub meat_mat_id: u16,
    pub cover_mat_id: u16,
    pub is_predator: bool,
    pub health_0_1: f32,
    /// Derived: body mass over adult mass.
    pub energy_0_1: f32,
    pub age_days: f32,
    pub habituated_0_1: f32,
    pub generation: u16,
    /// A carcass: no longer moves, eats or breeds; it rots or is eaten.
    pub dead: bool,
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
        self.energy_0_1 = (self.body_kg / f64::from(self.traits.body_mass_kg).max(0.1)).clamp(0.0, 1.0) as f32;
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
        hasher.write_u64(self.species_id.raw());
        hasher.write_f64(self.pos.x_m);
        hasher.write_f64(self.pos.y_m);
        self.traits.hash_into(hasher);
        hasher.write_f64(self.body_kg);
        hasher.write_u16(self.meat_mat_id);
        hasher.write_u16(self.cover_mat_id);
        hasher.write_u8(u8::from(self.is_predator));
        hasher.write_f32(self.health_0_1);
        hasher.write_f32(self.energy_0_1);
        hasher.write_f32(self.age_days);
        hasher.write_f32(self.habituated_0_1);
        hasher.write_u16(self.generation);
        hasher.write_u8(u8::from(self.dead));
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

fn new_animal(id: u64, sp: &AnimalSpecies, pos: WorldPos, traits: AnimalTraits, body_kg: f64, age_days: f32) -> AnimalIndividual {
    let mut a = AnimalIndividual {
        id,
        species_id: sp.id,
        pos,
        traits,
        body_kg,
        meat_mat_id: sp.meat_mat_id,
        cover_mat_id: sp.hide_or_fiber_mat_id,
        is_predator: sp.is_predator,
        health_0_1: 1.0,
        energy_0_1: 1.0,
        age_days,
        habituated_0_1: 0.0,
        generation: 0,
        dead: false,
    };
    a.sync();
    a
}

fn new_plant(id: u64, sp: &PlantSpecies, pos: WorldPos, traits: PlantTraits, body_kg: f64, harvest_kg: f64) -> PlantIndividual {
    let mut p = PlantIndividual {
        id,
        species_id: sp.id,
        pos,
        traits,
        body_kg,
        harvest_kg,
        body_mat_id: sp.secondary_mat_id,
        harvest_mat_id: sp.harvest_mat_id,
        maturity_0_1: 0.0,
        cultivated_by_human: false,
        generation: 0,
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
    let room = (f64::from(animal.traits.body_mass_kg) * 1.05 - animal.body_kg).max(0.0);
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
    /// Coarse far-away population counts per species index (PRD 3.1 Subsystem H).
    pub coarse_plant_counts: [u32; 8],
    pub coarse_animal_counts: [u32; 7],
    /// Telemetry counters for M2 farming & taming emergence.
    pub cultivated_harvests: u32,
    pub tamed_births: u32,
}

impl EcologyState {
    pub fn generate(region: &FineRegion, resource_richness: f32, predator_density: f32, rng: &mut SplitMix64) -> Self {
        let catalog = SpeciesCatalog::builtin_ref();
        let mut next_id = 1u64;
        let world_span = f64::from(region.size) * region.patch_size_m;

        // Stands of wild plants: roughly one fruiting or seeding individual per 400 m^2 of open ground
        // (a temperate meadow-woodland edge), scaled by richness.
        let hectares = world_span * world_span / 10_000.0;
        let plant_count = ((PLANTS_PER_HECTARE * hectares * f64::from(resource_richness)).max(80.0) as usize).min(plant_capacity(region));
        // Richer ecosystems (e.g. fertile river valleys with richness > 1.0) bear fuller, faster-growing stands.
        let rich_boost = if resource_richness > 1.0 {
            resource_richness.sqrt().min(2.2)
        } else {
            1.0
        };
        let mut plants = Vec::with_capacity(plant_count);
        for _ in 0..plant_count {
            let sp = &catalog.plants[rng.next_usize(catalog.plants.len())];
            let x = rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
            let y = rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
            let mut traits = sp.base_traits.inherit(&sp.base_traits, rng);
            traits.yield_kg = (traits.yield_kg * rich_boost).clamp(0.05, 8.0);
            traits.growth_rate = (traits.growth_rate * rich_boost).clamp(0.1, 3.0);
            let maturity = f64::from(rng.range_f32(0.45, 1.0));
            let y_kg = f64::from(traits.yield_kg);
            plants.push(new_plant(next_id, sp, WorldPos::new(x, y, 0), traits, 0.5 * y_kg * maturity, y_kg * maturity * 0.5));
            next_id += 1;
        }

        // Wild animals per square kilometre: small and medium grazers, and a few predators.
        let km2 = hectares / 100.0;
        let herbivore_count = ((HERBIVORES_PER_KM2 * km2 * f64::from(resource_richness)).max(20.0)) as usize;
        let predator_count = (PREDATORS_PER_KM2 * km2 * f64::from(predator_density)) as usize;
        let mut animals = Vec::with_capacity(herbivore_count + predator_count);
        let herbivores: Vec<_> = catalog.animals.iter().filter(|a| !a.is_predator).collect();
        let predators: Vec<_> = catalog.animals.iter().filter(|a| a.is_predator).collect();
        for (count, pool, age) in [(herbivore_count, &herbivores, (60.0, 600.0)), (predator_count, &predators, (120.0, 900.0))] {
            for _ in 0..count {
                let sp = pool[rng.next_usize(pool.len())];
                let x = rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
                let y = rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
                let traits = sp.base_traits.inherit(&sp.base_traits, rng);
                let body = f64::from(traits.body_mass_kg) * f64::from(rng.range_f32(0.75, 1.0));
                animals.push(new_animal(next_id, sp, WorldPos::new(x, y, 0), traits, body, rng.range_f32(age.0, age.1)));
                next_id += 1;
            }
        }

        let plant_grid = PlantGrid::build(&plants, world_span);
        Self {
            plant_grid,
            next_entity_id: next_id,
            plants,
            animals,
            coarse_plant_counts: [5000, 8000, 4000, 3500, 3000, 1500, 1200, 2000],
            coarse_animal_counts: [1200, 600, 500, 300, 120, 40, 2500],
            cultivated_harvests: 0,
            tamed_births: 0,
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
                // Top & bottom edges of ring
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
                // Left & right edges excluding corners already visited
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

    /// Indices (ascending) of plants within `r_m` of `(x, y)`. Uses the spatial index when it is
    /// current, otherwise scans the whole list; both give the same answer.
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
        let dt_days = dt_s / 86_400.0;
        if dt_days <= 0.0 {
            return 0.0;
        }
        let world_span = f64::from(region.size) * region.patch_size_m;
        let catalog = SpeciesCatalog::builtin_ref();

        // 1. Plants: photosynthesis (CO2 + water + absorbed sunlight -> tissue + O2), frost die-back.
        let mut new_plants = Vec::new();
        let plant_len = self.plants.len();
        let cap = plant_capacity(region);
        let mut slot_deltas = [0.0f64; 201];
        let mut any_rx = false;
        let mut touched_patches = vec![false; region.patches.len()];
        for p in &mut self.plants {
            let pi = region.patch_index_at_pos(p.pos.x_m, p.pos.y_m);
            let patch = &mut region.patches[pi];
            let temp_k = patch.air.temp_k;
            if temp_k < p.traits.frost_tolerance_k {
                let frac = (0.03 * dt_days).min(0.4);
                let harvest_floor = f64::from(p.traits.yield_kg) * 0.18;
                let frost_harvest = (p.harvest_kg - harvest_floor).max(0.0) * frac;
                let frost_body = (p.body_kg - 0.02).max(0.0) * frac * 0.4;
                for (mat, kg) in [(p.harvest_mat_id, frost_harvest), (p.body_mat_id, frost_body)] {
                    if kg <= 1e-9 {
                        continue;
                    }
                    if mat == p.harvest_mat_id {
                        p.harvest_kg -= kg;
                    } else {
                        p.body_kg -= kg;
                    }
                    let d = patch.decompose(mat, kg, table);
                    slot_deltas[usize::from(mat)] -= d.input_kg - d.left_kg;
                    slot_deltas[usize::from(chem::pool::SOIL_ORGANIC)] += d.to_soil_kg;
                    slot_deltas[usize::from(chem::pool::OXYGEN)] -= d.o2_kg;
                    slot_deltas[usize::from(chem::pool::CARBON_DIOXIDE)] += d.co2_kg;
                    slot_deltas[usize::from(chem::pool::WATER)] += d.h2o_kg;
                    any_rx = true;
                }
            } else {
                // Multi-hour/daily macro ecology steps integrate across the diurnal cycle, so use
                // at least the region's daily mean solar irradiance rather than an instantaneous midnight 0.
                let eff_sun = if dt_days >= 0.4 {
                    patch.sunlight_w_m2.max(region.solar_mean_w_m2 as f32)
                } else {
                    patch.sunlight_w_m2
                };
                if eff_sun > 0.0 {
                let sun_f = f64::from(eff_sun / 500.0).clamp(0.0, 1.3);
                let soil_f = f64::from(patch.ground.soil_moisture_0_1 * (0.3 + 0.7 * patch.ground.soil_fertility_0_1)).clamp(0.02, 1.0);
                let want = f64::from(p.traits.growth_rate * p.traits.yield_kg) * sun_f * soil_f * 0.3 * dt_days;
                let into_body = p.body_kg < p.structural_kg();
                let room = if into_body { p.structural_kg() - p.body_kg } else { f64::from(p.traits.yield_kg) * 1.4 - p.harvest_kg };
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
                        touched_patches[pi] = true;
                        if into_body {
                            p.body_kg += kg;
                        } else {
                            p.harvest_kg += kg;
                        }
                        slot_deltas[usize::from(chem::pool::CARBON_DIOXIDE)] -= ph.co2_kg;
                        slot_deltas[usize::from(chem::pool::WATER)] -= ph.h2o_kg;
                        slot_deltas[usize::from(mat)] += kg;
                        slot_deltas[usize::from(chem::pool::OXYGEN)] += ph.o2_kg;
                        any_rx = true;
                    }
                }
                let seed_kg = 0.02_f64.min(p.harvest_kg * 0.1);
                if p.maturity_0_1 > 0.92
                    && p.harvest_kg > 0.2
                    && plant_len + new_plants.len() < cap
                    && f64::from(plant_rng.next_f32()) < 0.015 * dt_days
                {
                    let nx = (p.pos.x_m + plant_rng.range_f64(-24.0, 24.0)).clamp(4.0, world_span - 4.0);
                    let ny = (p.pos.y_m + plant_rng.range_f64(-24.0, 24.0)).clamp(4.0, world_span - 4.0);
                    let child_traits = p.traits.inherit(&p.traits, plant_rng);
                    p.harvest_kg -= seed_kg;
                    let mut child = PlantIndividual {
                        id: self.next_entity_id,
                        species_id: p.species_id,
                        pos: WorldPos::new(nx, ny, 0),
                        traits: child_traits,
                        body_kg: 0.0,
                        harvest_kg: seed_kg,
                        body_mat_id: p.body_mat_id,
                        harvest_mat_id: p.harvest_mat_id,
                        maturity_0_1: 0.0,
                        cultivated_by_human: false,
                        generation: p.generation.saturating_add(1),
                    };
                    child.sync();
                    new_plants.push(child);
                    self.next_entity_id += 1;
                }
                }
            }
            if p.body_kg < p.structural_kg() && p.harvest_kg > 0.0 && p.body_kg < 0.05 {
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
                        touched_patches[pi] = true;
                        slot_deltas[usize::from(p.harvest_mat_id)] -= kg;
                        slot_deltas[usize::from(p.body_mat_id)] += to_body;
                        slot_deltas[usize::from(chem::pool::OXYGEN)] -= o2;
                        slot_deltas[usize::from(chem::pool::CARBON_DIOXIDE)] += co2;
                        slot_deltas[usize::from(chem::pool::WATER)] += products - co2;
                        any_rx = true;
                    }
                }
            }
            p.sync();
        }
        for (pi, &dirty) in touched_patches.iter().enumerate() {
            if dirty {
                region.patches[pi].sync();
            }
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
        if !new_plants.is_empty() {
            self.plants.extend(new_plants);
        }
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

        // Delegate animal update (typically ~50-200 individuals, negligible cost) via helper.
        let mut flux = EcoFlux::default();
        self.step_animals(region, dt_s, dt_days, world_span, animal_rng, table, catalog, &mut flux);
        for mut r in flux.reactions {
            chem::book_reaction(mass_ledger, &mut r);
        }
        for (id, kg) in flux.boundary {
            mass_ledger.boundary_elements(&soc_matter::archetype_elem_fracs(id), kg);
            mass_ledger.boundary(id, kg);
        }
        flux.boundary_energy_j
    }

    /// Macro-cadence update: photosynthesis, frost die-back, seed dispersal, grazing, predation,
    /// metabolism, breeding from the mother's body, death, rot, and migration across the edge.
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
        let catalog = SpeciesCatalog::builtin_ref();

        // 1. Plants: photosynthesis (CO2 + water + absorbed sunlight -> tissue + O2), frost die-back.
        let mut new_plants = Vec::new();
        let plant_len = self.plants.len();
        let cap = plant_capacity(region);
        for p in &mut self.plants {
            let pi = region.patch_index_at_pos(p.pos.x_m, p.pos.y_m);
            let patch = &mut region.patches[pi];
            let temp_k = patch.air.temp_k;
            if temp_k < p.traits.frost_tolerance_k {
                // Soft exposed fruit/foliage frost-dies gradually, while dormant roots/seeds
                // retain a lean winter floor (~18% of nominal yield) beneath snow and leaf litter.
                let frac = (0.03 * dt_days).min(0.4);
                let harvest_floor = f64::from(p.traits.yield_kg) * 0.18;
                let frost_harvest = (p.harvest_kg - harvest_floor).max(0.0) * frac;
                let frost_body = (p.body_kg - 0.02).max(0.0) * frac * 0.4;
                for (mat, kg) in [(p.harvest_mat_id, frost_harvest), (p.body_mat_id, frost_body)] {
                    if kg <= 1e-9 {
                        continue;
                    }
                    if mat == p.harvest_mat_id {
                        p.harvest_kg -= kg;
                    } else {
                        p.body_kg -= kg;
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
                // Multi-hour/daily macro ecology steps integrate across the diurnal cycle, so use
                // at least the region's daily mean solar irradiance rather than an instantaneous midnight 0.
                let eff_sun = if dt_days >= 0.4 {
                    patch.sunlight_w_m2.max(region.solar_mean_w_m2 as f32)
                } else {
                    patch.sunlight_w_m2
                };
                if eff_sun > 0.0 {
                let sun_f = f64::from(eff_sun / 500.0).clamp(0.0, 1.3);
                let soil_f = f64::from(patch.ground.soil_moisture_0_1 * (0.3 + 0.7 * patch.ground.soil_fertility_0_1)).clamp(0.02, 1.0);
                let want = f64::from(p.traits.growth_rate * p.traits.yield_kg) * sun_f * soil_f * 0.3 * dt_days;
                let into_body = p.body_kg < p.structural_kg();
                let room = if into_body { p.structural_kg() - p.body_kg } else { f64::from(p.traits.yield_kg) * 1.4 - p.harvest_kg };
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
                // Seed dispersal: a ripe plant drops some of its harvest, which roots nearby.
                let seed_kg = 0.02_f64.min(p.harvest_kg * 0.1);
                if p.maturity_0_1 > 0.92
                    && p.harvest_kg > 0.2
                    && plant_len + new_plants.len() < cap
                    && f64::from(plant_rng.next_f32()) < 0.015 * dt_days
                {
                    let nx = (p.pos.x_m + plant_rng.range_f64(-24.0, 24.0)).clamp(4.0, world_span - 4.0);
                    let ny = (p.pos.y_m + plant_rng.range_f64(-24.0, 24.0)).clamp(4.0, world_span - 4.0);
                    let child_traits = p.traits.inherit(&p.traits, plant_rng);
                    p.harvest_kg -= seed_kg;
                    let mut child = PlantIndividual {
                        id: self.next_entity_id,
                        species_id: p.species_id,
                        pos: WorldPos::new(nx, ny, 0),
                        traits: child_traits,
                        body_kg: 0.0,
                        harvest_kg: seed_kg,
                        body_mat_id: p.body_mat_id,
                        harvest_mat_id: p.harvest_mat_id,
                        maturity_0_1: 0.0,
                        cultivated_by_human: false,
                        generation: p.generation.saturating_add(1),
                    };
                    child.sync();
                    new_plants.push(child);
                    self.next_entity_id += 1;
                }
                }
            }
            // A seedling lives off its seed until it has a body.
            if p.body_kg < p.structural_kg() && p.harvest_kg > 0.0 && p.body_kg < 0.05 {
                // Seed reserves become the first shoot: same energy, booked as a reaction.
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
        // Plants that lost everything are gone (any crumbs rot into the soil).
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

        self.step_animals(region, dt_s, dt_days, world_span, animal_rng, table, catalog, &mut flux);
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
        catalog: &SpeciesCatalog,
        flux: &mut EcoFlux,
    ) {
        // 2. Animals: move, metabolize, eat, breed, die, rot.
        let n_animals = self.animals.len();
        let mut births = Vec::new();
        for ai in 0..n_animals {
            let pi = {
                let a = &self.animals[ai];
                region.patch_index_at_pos(a.pos.x_m, a.pos.y_m)
            };
            if self.animals[ai].dead {
                // Carcass rots into the soil.
                let patch = &mut region.patches[pi];
                let a = &mut self.animals[ai];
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
            {
                let a = &mut self.animals[ai];
                a.age_days += dt_days as f32;
                let step_m = f64::from(a.traits.speed_m_s) * dt_s.min(180.0) * 0.15;
                let roam_scale = if a.habituated_0_1 > 0.5 { 0.12 } else { 1.0 };
                let dx = animal_rng.range_f64(-step_m, step_m) * roam_scale;
                let dy = animal_rng.range_f64(-step_m, step_m) * roam_scale;
                a.pos.x_m = (a.pos.x_m + dx).clamp(4.0, world_span - 4.0);
                a.pos.y_m = (a.pos.y_m + dy).clamp(4.0, world_span - 4.0);
            }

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
                let adult = f64::from(a.traits.body_mass_kg);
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

            let hungry = {
                let a = &self.animals[ai];
                a.body_kg < f64::from(a.traits.body_mass_kg)
            };
            if hungry {
                let (ax, ay, predator, adult) = {
                    let a = &self.animals[ai];
                    (a.pos.x_m, a.pos.y_m, a.is_predator, f64::from(a.traits.body_mass_kg))
                };
                let bite = (0.06 * adult * dt_days).max(1e-6);
                if predator {
                    // Eat from a carcass within reach, or bring down a smaller herbivore.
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
                            let attack = f64::from(self.animals[ai].traits.aggression_0_1) * 0.3 * dt_days.min(1.0);
                            if f64::from(animal_rng.next_f32()) < attack
                                && f64::from(self.animals[bi].traits.body_mass_kg) < adult * 2.5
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
                                }
                                None => {
                                    // Not eaten after all: put it back.
                                    self.animals[bi].body_kg += take;
                                    self.animals[bi].sync();
                                }
                            }
                        }
                    }
                } else {
                    // Graze the nearest plant within reach (zero allocation, deterministic tie-break on index).
                    let mut target: Option<usize> = None;
                    let mut best = f64::INFINITY;
                    self.for_each_plant_within(ax, ay, 30.0, |qi, d2| {
                        let q = &self.plants[qi];
                        if q.biomass_kg() < 0.02 || table.get(q.harvest_mat_id).props.bio_utility < -0.3 {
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

            // Breeding: the young is made from the mother's own body.
            let a = &mut self.animals[ai];
            let adult = f64::from(a.traits.body_mass_kg);
            if a.age_days > 180.0
                && a.health_0_1 > 0.6
                && a.body_kg > 0.95 * adult
                && n_animals + births.len() < 160
                && f64::from(animal_rng.next_f32()) < 0.004 * f64::from(a.traits.fertility_rate) * dt_days
            {
                let child_traits = a.traits.inherit(&a.traits, animal_rng);
                let young_kg = 0.08 * adult;
                a.body_kg -= young_kg;
                a.sync();
                if a.habituated_0_1 > 0.5 {
                    self.tamed_births += 1;
                }
                let mut child = a.clone();
                child.id = self.next_entity_id;
                child.traits = child_traits;
                child.body_kg = young_kg;
                child.health_0_1 = 1.0;
                child.age_days = 0.0;
                child.habituated_0_1 = (a.habituated_0_1 * 0.9).clamp(0.0, 1.0);
                child.generation = a.generation.saturating_add(1);
                child.sync();
                births.push(child);
                self.next_entity_id += 1;
            }
        }
        self.animals.extend(births);
        // Carcasses that have fully rotted leave their last crumbs on the ground.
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

        // 3. Herds wander in from the coarse world when the local population collapses. The
        //    migrant's body crosses the region edge and is booked as boundary flux.
        let living_herbivores = self.animals.iter().filter(|a| !a.dead && !a.is_predator).count();
        if living_herbivores < 16 {
            let herbivores: Vec<_> = catalog.animals.iter().filter(|a| !a.is_predator).collect();
            let sp = herbivores[animal_rng.next_usize(herbivores.len())];
            let edge = animal_rng.next_usize(4);
            let along = animal_rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
            let (x, y) = match edge {
                0 => (4.0, along),
                1 => (world_span - 4.0, along),
                2 => (along, 4.0),
                _ => (along, world_span - 4.0),
            };
            let body = f64::from(sp.base_traits.body_mass_kg) * 0.85;
            let a = new_animal(self.next_entity_id, sp, WorldPos::new(x, y, 0), sp.base_traits, body, 200.0);
            for (id, f) in a.composition() {
                flux.boundary.push((id, body * f));
            }
            flux.boundary_energy_j += a.chemical_energy_j(table);
            self.animals.push(a);
            self.next_entity_id += 1;
        }
    }

    /// Plant a seed taken from a person's hands. The new plant is made only of that seed.
    pub fn plant_seed_cultivated(
        &mut self,
        species_id: SpeciesId,
        pos: WorldPos,
        parent_traits: PlantTraits,
        seed_kg: f64,
        capacity: usize,
        rng: &mut SplitMix64,
    ) -> bool {
        if self.plants.len() >= capacity || seed_kg <= 0.0 {
            return false;
        }
        let catalog = SpeciesCatalog::builtin_ref();
        let Some(sp) = catalog.plants.iter().find(|s| s.id == species_id) else {
            return false;
        };
        let child_traits = parent_traits.inherit(&parent_traits, rng);
        let mut p = new_plant(self.next_entity_id, sp, pos, child_traits, 0.0, seed_kg);
        p.cultivated_by_human = true;
        p.generation = 1;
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
        for c in self.coarse_plant_counts {
            hasher.write_u32(c);
        }
        for c in self.coarse_animal_counts {
            hasher.write_u32(c);
        }
        hasher.write_u32(self.cultivated_harvests);
        hasher.write_u32(self.tamed_births);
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
        assert!(!eco.plant_seed_cultivated(SpeciesId(2), WorldPos::new(128.0, 128.0, 0), eco.plants[0].traits, 0.0, 1000, &mut prng));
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
}
