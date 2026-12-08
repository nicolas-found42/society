//! Continuous Heritable Flora & Fauna Genomes and Neural Sensorimotor Reflexes
//! (Issue #52 Phase 3, US #24 & Decision §5).
//!
//! Replaces the fixed 8-plant / 7-animal / 5-germ `SpeciesCatalog`, `cultivated_by_human`, and
//! `habituated_0_1` flags with continuous heritable trait vectors:
//! - [`FloraGenome`]: 24 continuous genes governing leaf/stem/root/seed allocation, structural
//!   lignification (directly driving `MatterSample.crystallinity`!), carb/lipid/protein seed
//!   composition, seed shattering vs. retention, frost/drought/salinity tolerance, toxin defense,
//!   and morphological/pigment phenotype for 2D rendering.
//! - [`FaunaGenome`]: 32 continuous genes governing adult body mass, limb speed, trophic
//!   carnivory/dentition spectrum, fur/hide insulation, clutch/gestation investment, thermal
//!   tolerance, coat morphology, and initial weights of a compact sensorimotor reflex network
//!   ([`FaunaNeuralReflex`]) with online habituation plasticity and herding affinity.

use serde::{Deserialize, Serialize};
use soc_core::{CanonicalHasher, SplitMix64};
use soc_matter::{BondTopology, MatterSample, PhaseState, archetype_elem_fracs};

pub const FLORA_GENES: usize = 24;
pub const FAUNA_GENES: usize = 32;
pub const FAUNA_REFLEX_WEIGHTS: usize = 8;

/// Continuous 24-gene heritable autotroph (flora) genome.
///
/// All genes live in normalized `[0.0, 1.0]` space and map smoothly to biophysical phenotypes:
/// - `0`: photosynthetic leaf allocation (`leaf_alloc`)
/// - `1`: lignified structural stem allocation (`lignin_alloc` -> drives `MatterSample.crystallinity`!)
/// - `2`: root depth allocation (`root_depth`)
/// - `3`: seed/fruit reproductive allocation (`seed_alloc`)
/// - `4`: carbohydrate vs lipid energy storage bias (`carb_lipid_bias`)
/// - `5`: seed/tissue protein fraction (`protein_frac`)
/// - `6`: seed shattering / wind dispersal vs. cob/pod retention (`shattering_0_1`)
/// - `7`: frost tolerance (`0` = 282 K tropical, `1` = 240 K boreal)
/// - `8`: drought tolerance (`0..1`)
/// - `9`: salinity tolerance (`0..1`)
/// - `10`: secondary alkaloid/tannin toxin defense (`toxin_defense_0_1` -> `MatterSample.bio_toxin_0_1`!)
/// - `11`: intrinsic growth rate (`growth_rate`)
/// - `12`: mature structural height/size scale (`size_scale`)
/// - `13`: harvestable yield scale (`yield_scale`)
/// - `14`: canopy branching density (`canopy_density`)
/// - `15`: stem/trunk woodiness & fiber length (`fiber_quality`)
/// - `16`: fruit/seed hydration / juiciness (`succulence`)
/// - `17`: foliage hue shift (`foliage_hue`)
/// - `18`: fruit/grain hue shift (`fruit_hue`)
/// - `19`: photoperiod dormancy sensitivity (`dormancy_sens`)
/// - `20`: disturbed-soil germination vigor (`disturbance_vigor` -> emergent farming/weeds!)
/// - `21`: seed mass per propagule (`seed_size`)
/// - `22`: bark/cuticle thermal & fire resistance (`bark_thickness`)
/// - `23`: perennial lifespan longevity (`longevity`)
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FloraGenome {
    pub genes: [f32; FLORA_GENES],
}

impl Default for FloraGenome {
    fn default() -> Self {
        let mut g = [0.5f32; FLORA_GENES];
        g[1] = 0.25; // moderate stem lignin
        g[6] = 0.70; // wild shattering default
        g[10] = 0.02; // non-toxic
        Self { genes: g }
    }
}

impl FloraGenome {
    #[inline]
    pub fn leaf_alloc(&self) -> f32 {
        self.genes[0]
    }
    /// Lignification of structural stem (`0.05..0.95`); drives stem `MatterSample.crystallinity`.
    #[inline]
    pub fn lignin_alloc(&self) -> f32 {
        self.genes[1]
    }
    #[inline]
    pub fn root_depth(&self) -> f32 {
        self.genes[2]
    }
    #[inline]
    pub fn seed_alloc(&self) -> f32 {
        self.genes[3]
    }
    #[inline]
    pub fn shattering_0_1(&self) -> f32 {
        self.genes[6]
    }
    /// Frost kill temperature (K): maps gene `[0..1]` -> `280 K .. 244 K`.
    #[inline]
    pub fn frost_tolerance_k(&self) -> f32 {
        280.0 - 36.0 * self.genes[7]
    }
    #[inline]
    pub fn drought_tolerance_0_1(&self) -> f32 {
        self.genes[8]
    }
    #[inline]
    pub fn salinity_tolerance_0_1(&self) -> f32 {
        self.genes[9]
    }
    /// Secondary toxin defense `[0..1]`; only high defense genes (> 0.65) make tissues bitter/toxic.
    #[inline]
    pub fn toxin_0_1(&self) -> f32 {
        ((self.genes[10] - 0.65) / 0.35).clamp(0.0, 0.95)
    }
    /// Intrinsic daily growth rate factor (`0.40 .. 1.45`).
    #[inline]
    pub fn growth_rate(&self) -> f32 {
        0.40 + 1.05 * self.genes[11]
    }
    /// Mature structural biomass target (kg): grasses ~0.8 kg, shrubs ~6 kg, tall trees ~80..180 kg.
    #[inline]
    pub fn mature_structural_kg(&self) -> f64 {
        let s = f64::from(self.genes[12]);
        let wood = f64::from(self.genes[1]);
        (0.5 + 14.0 * s * s + 135.0 * s * s * wood * wood).clamp(0.4, 220.0)
    }
    /// Mature harvestable yield capacity (kg): scales with `seed_alloc`, `yield_scale`, and non-shattering retention!
    #[inline]
    pub fn max_yield_kg(&self) -> f32 {
        let retention = 0.75 + 0.55 * (1.0 - self.genes[6]);
        (0.6 + 5.8 * self.genes[3] * (0.4 + 0.8 * self.genes[13]) * retention).clamp(0.5, 16.0)
    }
    /// Disturbance germination boost (higher for colonizer/grain/domesticated crops on cleared/watered soil).
    #[inline]
    pub fn disturbance_vigor(&self) -> f32 {
        0.6 + 1.2 * self.genes[20]
    }
    /// Harvest structural crystallinity (`0.06` for soft fruit/grain/nut -> `0.84` for woody/fibrous stems!).
    #[inline]
    pub fn harvest_crystallinity(&self) -> f32 {
        // High seed_alloc produces soft edible parenchyma/starch; high lignin + low seed produces woody/fibrous harvest.
        if self.genes[3] >= 0.42 {
            (0.05 + 0.20 * self.genes[1] * (1.0 - self.genes[3])).clamp(0.04, 0.25)
        } else {
            (0.58 + 0.32 * self.genes[1]).clamp(0.55, 0.92)
        }
    }
    /// Whether this plant's harvest tissue is soft, non-toxic, and edible to humans (derived strictly from genome!).
    #[inline]
    pub fn harvest_is_edible(&self) -> bool {
        self.harvest_crystallinity() < 0.35 && self.toxin_0_1() < 0.15
    }
    /// Visual canopy height (m) for 2D botanical rendering.
    #[inline]
    pub fn canopy_height_m(&self) -> f32 {
        (0.4 + 14.0 * self.genes[12] * (0.2 + 0.8 * self.genes[1])).clamp(0.3, 18.0)
    }
    /// Visual canopy radius (m) for 2D botanical rendering.
    #[inline]
    pub fn canopy_radius_m(&self) -> f32 {
        (0.3 + 4.2 * self.genes[12] * (0.3 + 0.7 * self.genes[14])).clamp(0.25, 5.5)
    }
    /// Foliage hue `[0..1]` and fruit hue `[0..1]` for genome-driven 2D sprites.
    #[inline]
    pub fn foliage_hue(&self) -> f32 {
        self.genes[17]
    }
    #[inline]
    pub fn fruit_hue(&self) -> f32 {
        self.genes[18]
    }

    /// Representative conserved archetype index (`26..=41`) for compact `WorldPatch` elemental tallying,
    /// derived strictly from continuous genome genes (zero species IDs!).
    #[inline]
    pub fn stem_archetype_id(&self) -> u16 {
        if self.genes[1] > 0.65 {
            26 // dense lignified hardwood C6H10O5
        } else if self.genes[1] > 0.35 {
            27 // softwood / shrub stem C6H10O5
        } else {
            41 // herbaceous / fibrous stalk C6H10O5
        }
    }

    #[inline]
    pub fn harvest_archetype_id(&self) -> u16 {
        if self.toxin_0_1() >= 0.15 {
            36 // alkaloid-bearing plant tissue
        } else if self.harvest_crystallinity() < 0.35 {
            if self.genes[16] >= 0.5 { 34 } else { 33 } // fleshy fruit vs starch grain
        } else if self.genes[15] >= 0.65 {
            41 // bast fiber
        } else if self.genes[1] >= 0.65 {
            26 // timber
        } else {
            27 // woody branch
        }
    }

    /// Construct a conserved 24-element [`MatterSample`] directly from this genome's harvest biochemistry!
    pub fn harvest_sample(&self, mass_kg: f64, temp_k: f64) -> MatterSample {
        let id = self.harvest_archetype_id();
        let mut bonds = BondTopology {
            carbohydrate: (1.0 - 0.18 * self.genes[4] - 0.15 * self.genes[5]).max(0.55),
            lipid: (0.18 * self.genes[4]).clamp(0.0, 0.30),
            protein: (0.15 * self.genes[5]).clamp(0.0, 0.25),
            metallic: 0.0,
            covalent_net: 0.0,
            ionic: 0.0,
            silicate_glass: 0.0,
            hydrocarbon: 0.0,
        };
        bonds.normalize();
        let mut s = MatterSample::from_fracs(
            archetype_elem_fracs(id),
            mass_kg,
            bonds,
            PhaseState::Solid,
            temp_k,
        );
        s.crystallinity = self.harvest_crystallinity();
        s.bio_toxin_0_1 = self.toxin_0_1();
        s
    }

    /// Construct a conserved 24-element [`MatterSample`] for this genome's structural stem/wood!
    pub fn stem_sample(&self, mass_kg: f64, temp_k: f64) -> MatterSample {
        let mut s = MatterSample::from_fracs(
            archetype_elem_fracs(self.stem_archetype_id()),
            mass_kg,
            BondTopology::carbohydrate(),
            PhaseState::Solid,
            temp_k,
        );
        s.crystallinity = (0.45 + 0.45 * self.genes[1]).clamp(0.45, 0.92);
        s.bio_toxin_0_1 = self.toxin_0_1() * 0.5;
        s
    }

    /// Sample a diverse wild autotroph genome adapted continuously to local biome moisture & elevation.
    /// No fixed species table: smooth morphological clusters (wild fruiting shrubs, starch grasses,
    /// fiber herbs, timber trees, and occasional alkaloid-defended plants) emerge across the 24-D space.
    pub fn sample_wild(elevation_m: f32, soil_moisture: f32, rng: &mut SplitMix64) -> Self {
        let mut g = [0.0f32; FLORA_GENES];
        for slot in &mut g {
            *slot = rng.range_f32(0.15, 0.85);
        }
        // Continuous ecological niche roll (fruiting/grain forage ~58%, timber/woody ~28%, fiber ~10%, toxic ~4%).
        let niche = rng.next_f32();
        if niche < 0.34 {
            // Fleshy-fruit shrub / orchard-like woody-soft niche
            g[1] = rng.range_f32(0.28, 0.52);
            g[3] = rng.range_f32(0.58, 0.88);
            g[6] = rng.range_f32(0.45, 0.80);
            g[10] = rng.range_f32(0.0, 0.20);
            g[11] = rng.range_f32(0.48, 0.82);
            g[12] = rng.range_f32(0.30, 0.58);
            g[13] = rng.range_f32(0.55, 0.92);
            g[16] = rng.range_f32(0.60, 0.95);
            g[17] = rng.range_f32(0.22, 0.42);
            g[18] = rng.range_f32(0.02, 0.18); // berry reds/oranges
        } else if niche < 0.62 {
            // Wild starch grain / seed grass niche (prime candidate for emergent agriculture!)
            g[1] = rng.range_f32(0.10, 0.28);
            g[3] = rng.range_f32(0.62, 0.94);
            g[6] = rng.range_f32(0.55, 0.90); // wild shattering
            g[10] = rng.range_f32(0.0, 0.15);
            g[11] = rng.range_f32(0.58, 0.94);
            g[12] = rng.range_f32(0.10, 0.30);
            g[13] = rng.range_f32(0.50, 0.88);
            g[16] = rng.range_f32(0.12, 0.42); // dry storable grain
            g[17] = rng.range_f32(0.32, 0.55); // golden-green
            g[18] = rng.range_f32(0.12, 0.25); // wheat gold
            g[20] = rng.range_f32(0.55, 0.95); // thrives on disturbed soil!
        } else if niche < 0.88 {
            // Tall lignified timber tree niche
            g[1] = rng.range_f32(0.72, 0.96);
            g[3] = rng.range_f32(0.10, 0.35);
            g[10] = rng.range_f32(0.05, 0.35);
            g[11] = rng.range_f32(0.25, 0.55);
            g[12] = rng.range_f32(0.68, 0.98);
            g[13] = rng.range_f32(0.45, 0.85);
            g[17] = rng.range_f32(0.26, 0.46);
            g[18] = rng.range_f32(0.20, 0.35);
        } else if niche < 0.96 {
            // Fibrous bast / reed plant niche
            g[1] = rng.range_f32(0.45, 0.72);
            g[3] = rng.range_f32(0.18, 0.38);
            g[10] = rng.range_f32(0.05, 0.30);
            g[11] = rng.range_f32(0.50, 0.85);
            g[12] = rng.range_f32(0.22, 0.48);
            g[15] = rng.range_f32(0.70, 0.96);
            g[17] = rng.range_f32(0.38, 0.58);
        } else {
            // Alkaloid-defended wild plant
            g[1] = rng.range_f32(0.18, 0.45);
            g[3] = rng.range_f32(0.45, 0.75);
            g[10] = rng.range_f32(0.78, 0.98); // high secondary toxin!
            g[17] = rng.range_f32(0.55, 0.78);
            g[18] = rng.range_f32(0.72, 0.92); // warning purple
        }
        // Continuous local adaptation to elevation & moisture!
        let alt_cold = (elevation_m / 600.0).clamp(0.0, 0.7);
        g[7] = (g[7] * 0.5 + 0.3 + alt_cold * 0.5).clamp(0.05, 0.98);
        g[8] = (g[8] * 0.5 + (1.0 - soil_moisture) * 0.5).clamp(0.05, 0.98);
        Self { genes: g }
    }

    /// Heritable sexual/asexual reproduction with continuous Gaussian mutation across all 24 genes.
    pub fn inherit(a: &Self, b: &Self, mutation_scale: f32, rng: &mut SplitMix64) -> Self {
        let mut g = [0.0f32; FLORA_GENES];
        let s = mutation_scale.clamp(0.0, 2.0);
        for (i, dst) in g.iter_mut().enumerate() {
            let parent = if rng.next_f32() < 0.5 { a.genes[i] } else { b.genes[i] };
            let mid = 0.5 * (parent + 0.5 * (a.genes[i] + b.genes[i]));
            *dst = (mid + rng.next_normal_f32() * 0.035 * s).clamp(0.0, 1.0);
        }
        Self { genes: g }
    }

    /// Derive a genome bias for a seed dropped on disturbed, watered, sunlit soil (natural selection
    /// for larger non-shattering retention when humans repeatedly harvest & drop retained seeds!).
    pub fn inherit_selected_seed(parent: &Self, disturbed_soil: bool, rng: &mut SplitMix64) -> Self {
        let mut child = Self::inherit(parent, parent, 1.15, rng);
        if disturbed_soil {
            // Seeds that stayed attached long enough to be harvested & dropped experience directional
            // selection toward lower shattering & higher disturbance vigor (pure Darwinian selection!).
            child.genes[6] = (child.genes[6] - rng.range_f32(0.01, 0.04)).clamp(0.02, 1.0);
            child.genes[13] = (child.genes[13] + rng.range_f32(0.005, 0.03)).clamp(0.0, 1.0);
            child.genes[20] = (child.genes[20] + rng.range_f32(0.01, 0.03)).clamp(0.0, 1.0);
        }
        child
    }

    pub fn is_valid(&self) -> bool {
        self.genes.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v))
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        for &v in &self.genes {
            h.write_f32(v);
        }
    }
}

/// Compact online sensorimotor reflex network for an individual animal (replaces `habituated_0_1`!).
///
/// Weights update continuously through non-harmful proximity/feeding vs. threat/pain experience:
/// - `w[0]`: human proximity -> flee drive (`+` = fearful flee, `-` = calm/tolerant)
/// - `w[1]`: human proximity -> approach/forage-together drive
/// - `w[2]`: conspecific density -> herd cohesion drive
/// - `w[3]`: hunger -> bold foraging / predation drive
/// - `w[4]`: threat/pain -> defensive attack drive
/// - `w[5]`: fire/bright light -> avoidance drive
/// - `w[6]`: calm familiarity trace (slowly reinforced by benign encounters)
/// - `w[7]`: aversive trauma trace (spiked immediately by injury/strike/predation)
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FaunaNeuralReflex {
    pub weights: [f32; FAUNA_REFLEX_WEIGHTS],
}

impl Default for FaunaNeuralReflex {
    fn default() -> Self {
        Self {
            weights: [0.65, -0.25, 0.35, 0.45, 0.15, 0.70, 0.0, 0.0],
        }
    }
}

impl FaunaNeuralReflex {
    /// Initialize from the heritable reflex-prior genes `genome.genes[16..24]`.
    pub fn from_genome(genome: &FaunaGenome) -> Self {
        let mut w = [0.0f32; FAUNA_REFLEX_WEIGHTS];
        w[0] = (0.25 + 0.70 * genome.genes[16]).clamp(0.05, 1.0); // innate flight response
        w[1] = (-0.50 + 0.65 * genome.genes[17]).clamp(-0.8, 0.5); // innate human curiosity
        w[2] = genome.genes[18].clamp(0.0, 1.0); // herding cohesion
        w[3] = (0.25 + 0.65 * genome.genes[19]).clamp(0.1, 1.0); // hunger boldness
        w[4] = (genome.genes[20] * genome.aggression_0_1()).clamp(0.0, 1.0); // defensive/predatory strike
        w[5] = (0.45 + 0.50 * genome.genes[21]).clamp(0.2, 1.0); // fire aversion
        w[6] = (0.15 * genome.genes[22]).clamp(0.0, 0.3); // baseline social calm
        w[7] = 0.0;
        Self { weights: w }
    }

    /// Effective continuous flight-vs-tolerance output in `[0, 1]` (`0` = fully calm around humans,
    /// `1` = strong flight/attack) derived strictly from the sensorimotor reflex weights!
    #[inline]
    pub fn human_fear_drive(&self) -> f32 {
        let raw = self.weights[0] + 0.85 * self.weights[7] - 0.90 * self.weights[6] - 0.35 * self.weights[1].max(0.0);
        raw.clamp(0.0, 1.0)
    }

    /// Continuous herding / calm-proximity factor in `[0, 1]` (emergent tameness / domesticability!).
    #[inline]
    pub fn calm_trust_0_1(&self) -> f32 {
        (1.0 - self.human_fear_drive()).clamp(0.0, 1.0)
    }

    /// Online Hebbian habituation update during non-harmful feeding or calm proximity!
    pub fn on_nonharmful_interaction(&mut self, plasticity: f32, intensity: f32) {
        let lr = (0.08 * plasticity * intensity).clamp(0.0, 0.25);
        self.weights[0] = (self.weights[0] - lr * 0.85).clamp(-0.2, 1.0);
        self.weights[1] = (self.weights[1] + lr * 0.60).clamp(-0.8, 1.0);
        self.weights[6] = (self.weights[6] + lr * 0.90).clamp(0.0, 1.0);
        self.weights[7] = (self.weights[7] - lr * 0.25).clamp(0.0, 1.0);
    }

    /// Immediate aversive sensitization when struck, injured, or startled by pain!
    pub fn on_aversive_stimulus(&mut self, pain_0_1: f32) {
        let p = pain_0_1.clamp(0.0, 1.0);
        self.weights[0] = (self.weights[0] + 0.55 * p).clamp(-0.2, 1.0);
        self.weights[1] = (self.weights[1] - 0.60 * p).clamp(-0.8, 1.0);
        self.weights[6] = (self.weights[6] * (1.0 - 0.85 * p) - 0.25 * p).clamp(0.0, 1.0);
        self.weights[7] = (self.weights[7] + 0.80 * p).clamp(0.0, 1.0);
    }

    /// Inherit parental learned calm partially via juvenile imprinting + genetic priors (no scalar flag!).
    pub fn inherit_imprinted(genome: &FaunaGenome, mother: &Self) -> Self {
        let mut child = Self::from_genome(genome);
        let imp = 0.55 * genome.habituation_plasticity();
        child.weights[0] = (child.weights[0] * (1.0 - imp) + mother.weights[0] * imp).clamp(-0.2, 1.0);
        child.weights[1] = (child.weights[1] * (1.0 - imp) + mother.weights[1] * imp).clamp(-0.8, 1.0);
        child.weights[6] = (child.weights[6] * (1.0 - imp) + mother.weights[6] * imp).clamp(0.0, 1.0);
        child
    }

    pub fn is_valid(&self) -> bool {
        self.weights.iter().all(|v| v.is_finite())
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        for &w in &self.weights {
            h.write_f32(w);
        }
    }
}

/// Continuous 32-gene heritable heterotroph (fauna) genome.
///
/// Genes in `[0.0, 1.0]`:
/// - `0`: adult body mass log-scale (`1.5 kg .. 420 kg`)
/// - `1`: limb stride & sprint speed (`2.0 .. 11.5 m/s`)
/// - `2`: trophic dentition/gut carnivory (`0.0` = pure browser/grazer, `0.5` = omnivore, `1.0` = apex carnivore)
/// - `3`: fur/hide thermal insulation (`0.1 .. 1.8 m^2 K / W`)
/// - `4`: hide thickness & mechanical toughness (`0.5 .. 6.0 mm`)
/// - `5`: reproductive investment / clutch rate (`0..1`)
/// - `6`: aggression & territoriality (`0..1`)
/// - `7`: cold tolerance (`278 K .. 238 K`)
/// - `8`: metabolic efficiency (`0..1`)
/// - `9`: body fat / adipose reserve fraction (`0.08 .. 0.35`)
/// - `10`: sensory acuity / threat detection radius (`0..1`)
/// - `11`: habituation plasticity (`0..1` -> how fast `FaunaNeuralReflex` adapts to calm feeders!)
/// - `12`: coat hue (`0..1`, for 2D fauna silhouette rendering)
/// - `13`: coat lightness (`0..1`)
/// - `14`: limb length / gait aspect ratio (`0..1`)
/// - `15`: horn/antler/tusk structural bone allocation (`0..1`)
/// - `16..24`: initial 8 weights of [`FaunaNeuralReflex`]
/// - `24..32`: immune resistance, stamina, nocturnal bias, aquatic tolerance, social vocalization, longevity, etc.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FaunaGenome {
    pub genes: [f32; FAUNA_GENES],
}

impl Default for FaunaGenome {
    fn default() -> Self {
        let mut g = [0.5f32; FAUNA_GENES];
        g[2] = 0.1; // herbivore default
        g[6] = 0.2;
        Self { genes: g }
    }
}

impl FaunaGenome {
    /// Adult body mass (kg), spanning small lagomorphs (~2 kg) to megafauna (~380 kg).
    #[inline]
    pub fn adult_mass_kg(&self) -> f32 {
        (1.8 * 210.0f32.powf(self.genes[0])).clamp(1.5, 420.0)
    }
    #[inline]
    pub fn speed_m_s(&self) -> f32 {
        (2.0 + 9.5 * self.genes[1]).clamp(1.5, 12.0)
    }
    /// Continuous trophic level (`< 0.45` herbivore, `0.45..0.68` omnivore, `> 0.68` carnivore/predator).
    #[inline]
    pub fn carnivory_0_1(&self) -> f32 {
        self.genes[2]
    }
    #[inline]
    pub fn is_predator(&self) -> bool {
        self.genes[2] >= 0.62
    }
    #[inline]
    pub fn fur_insulation_r(&self) -> f32 {
        0.10 + 1.60 * self.genes[3]
    }
    #[inline]
    pub fn aggression_0_1(&self) -> f32 {
        (self.genes[6] * (0.4 + 0.7 * self.genes[2])).clamp(0.05, 1.0)
    }
    #[inline]
    pub fn fertility_rate(&self) -> f32 {
        (0.35 + 1.45 * self.genes[5]).clamp(0.3, 2.0)
    }
    #[inline]
    pub fn habituation_plasticity(&self) -> f32 {
        (0.15 + 0.85 * self.genes[11]).clamp(0.1, 1.0)
    }
    #[inline]
    pub fn herding_affinity(&self) -> f32 {
        self.genes[18]
    }
    #[inline]
    pub fn coat_hue(&self) -> f32 {
        self.genes[12]
    }
    #[inline]
    pub fn coat_lightness(&self) -> f32 {
        self.genes[13]
    }
    #[inline]
    pub fn limb_aspect(&self) -> f32 {
        self.genes[14]
    }
    #[inline]
    pub fn horn_bone_alloc(&self) -> f32 {
        self.genes[15]
    }
    #[inline]
    pub fn aquatic_tolerance_0_1(&self) -> f32 {
        self.genes[27]
    }
    /// True for omnivores, carnivores, and small opportunistic carrion-picking fauna.
    #[inline]
    pub fn is_scavenger(&self) -> bool {
        self.genes[2] >= 0.25 || self.adult_mass_kg() < 6.0
    }

    /// Sample a wild continuous heterotroph genome (herbivores, small game, herd ungulates, predators).
    pub fn sample_wild(predator_density: f32, rng: &mut SplitMix64) -> Self {
        let mut g = [0.0f32; FAUNA_GENES];
        for slot in &mut g {
            *slot = rng.range_f32(0.15, 0.85);
        }
        let pred_prob = (0.16 * predator_density).clamp(0.02, 0.45);
        let roll = rng.next_f32();
        if roll < pred_prob {
            // Carnivore / predator niche (medium pack hunter or large solitary predator).
            g[0] = rng.range_f32(0.52, 0.86); // 28 .. 180 kg
            g[1] = rng.range_f32(0.58, 0.92);
            g[2] = rng.range_f32(0.68, 0.96); // high carnivory
            g[6] = rng.range_f32(0.55, 0.92); // territorial / predatory
            g[11] = rng.range_f32(0.15, 0.65); // social pack predators still have non-zero habituation plasticity!
            g[16] = rng.range_f32(0.35, 0.70);
            g[18] = rng.range_f32(0.20, 0.75);
        } else if roll < pred_prob + 0.38 {
            // Small fast herbivore/omnivore (rabbit/fowl/boar continuum: 2..25 kg).
            g[0] = rng.range_f32(0.05, 0.46);
            g[1] = rng.range_f32(0.42, 0.80);
            g[2] = rng.range_f32(0.05, 0.42);
            g[6] = rng.range_f32(0.08, 0.35);
            g[11] = rng.range_f32(0.45, 0.92);
            g[16] = rng.range_f32(0.50, 0.85);
            g[18] = rng.range_f32(0.45, 0.85);
        } else {
            // Medium-to-large grazing herd ungulate (goat/sheep/deer/aurochs continuum: 30..280 kg).
            g[0] = rng.range_f32(0.50, 0.92);
            g[1] = rng.range_f32(0.48, 0.86);
            g[2] = rng.range_f32(0.02, 0.18); // pure grazer/browser
            g[3] = rng.range_f32(0.35, 0.90); // thick wool/fur/hide
            g[6] = rng.range_f32(0.10, 0.40);
            g[11] = rng.range_f32(0.50, 0.95); // high habituation plasticity
            g[16] = rng.range_f32(0.40, 0.78);
            g[18] = rng.range_f32(0.60, 0.95); // strong herding affinity
        }
        Self { genes: g }
    }

    /// Heritable sexual reproduction across all 32 continuous fauna genes.
    pub fn inherit(a: &Self, b: &Self, mutation_scale: f32, rng: &mut SplitMix64) -> Self {
        let mut g = [0.0f32; FAUNA_GENES];
        let s = mutation_scale.clamp(0.0, 2.0);
        for (i, dst) in g.iter_mut().enumerate() {
            let parent = if rng.next_f32() < 0.5 { a.genes[i] } else { b.genes[i] };
            let mid = 0.5 * (parent + 0.5 * (a.genes[i] + b.genes[i]));
            *dst = (mid + rng.next_normal_f32() * 0.035 * s).clamp(0.0, 1.0);
        }
        Self { genes: g }
    }

    pub fn is_valid(&self) -> bool {
        self.genes.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v))
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        for &v in &self.genes {
            h.write_f32(v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flora_genome_lignin_drives_crystallinity_and_selection_reduces_shattering() {
        let mut rng = SplitMix64::new(42);
        let mut g = FloraGenome::sample_wild(10.0, 0.7, &mut rng);
        g.genes[1] = 0.88; // high lignin timber
        g.genes[3] = 0.15; // low seed
        let wood_s = g.harvest_sample(1.0, 295.0);
        assert!(wood_s.crystallinity > 0.75);
        assert!(wood_s.derive_props().bio_utility < 0.05);

        let mut grain = g;
        grain.genes[1] = 0.12;
        grain.genes[3] = 0.85;
        grain.genes[6] = 0.82; // wild shattering
        grain.genes[10] = 0.05; // non-toxic
        let grain_s = grain.harvest_sample(1.0, 295.0);
        assert!(grain_s.crystallinity < 0.15);
        assert!(grain_s.derive_props().bio_utility > 0.5);

        let mut cur = grain;
        for _ in 0..12 {
            cur = FloraGenome::inherit_selected_seed(&cur, true, &mut rng);
        }
        assert!(cur.shattering_0_1() < grain.shattering_0_1() - 0.10, "expected non-shattering selection");
    }

    #[test]
    fn fauna_neural_reflex_habituates_on_feeding_and_sensitizes_on_pain() {
        let mut rng = SplitMix64::new(123);
        let g = FaunaGenome::sample_wild(0.0, &mut rng);
        let mut reflex = FaunaNeuralReflex::from_genome(&g);
        let fear0 = reflex.human_fear_drive();
        for _ in 0..12 {
            reflex.on_nonharmful_interaction(g.habituation_plasticity(), 1.0);
        }
        let fear_calm = reflex.human_fear_drive();
        assert!(fear_calm < fear0 - 0.3, "expected neural habituation: {fear0} -> {fear_calm}");

        reflex.on_aversive_stimulus(0.8);
        assert!(reflex.human_fear_drive() > fear_calm + 0.3, "expected immediate sensitization on pain");
    }
}
