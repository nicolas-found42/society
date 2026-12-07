use serde::{Deserialize, Serialize};
use th_core::{AgentId, AssemblyId, CanonicalHasher, SplitMix64, WorldPos};
use th_mind::{AgentMind, BodyDrives};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HumanSex {
    Female,
    Male,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(usize)]
pub enum DeathCause {
    Starvation = 0,
    Dehydration = 1,
    Thermal = 2,
    Illness = 3,
    Wildlife = 4,
    Homicide = 5,
    Accident = 6,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct InheritedTraits {
    pub stature: f32,
    pub strength: f32,
    pub disease_resistance: f32,
    pub inbreeding_coeff: f32,
}

impl InheritedTraits {
    pub fn random_founder(rng: &mut SplitMix64) -> Self {
        Self {
            stature: rng.range_f32(0.88, 1.12),
            strength: rng.range_f32(0.85, 1.15),
            disease_resistance: rng.range_f32(0.40, 0.75),
            inbreeding_coeff: 0.0,
        }
    }

    pub fn inherit(
        a: &Self,
        b: &Self,
        relatedness: f32,
        inbreeding_harm: bool,
        rng: &mut SplitMix64,
    ) -> Self {
        let penalty = if inbreeding_harm {
            (relatedness * 0.35).clamp(0.0, 0.45)
        } else {
            0.0
        };
        Self {
            stature: (0.5 * (a.stature + b.stature) + rng.next_normal_f32() * 0.04 - penalty * 0.15)
                .clamp(0.65, 1.35),
            strength: (0.5 * (a.strength + b.strength) + rng.next_normal_f32() * 0.05 - penalty * 0.25)
                .clamp(0.50, 1.40),
            disease_resistance: (0.5 * (a.disease_resistance + b.disease_resistance)
                + rng.next_normal_f32() * 0.05
                - penalty * 0.40)
                .clamp(0.10, 0.95),
            inbreeding_coeff: relatedness.clamp(0.0, 1.0),
        }
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f32(self.stature);
        hasher.write_f32(self.strength);
        hasher.write_f32(self.disease_resistance);
        hasher.write_f32(self.inbreeding_coeff);
    }
}

/// Complete physical + cognitive state of one human (Subsystem I & J).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HumanAgent {
    pub id: AgentId,
    pub pos: WorldPos,
    pub sex: HumanSex,
    pub age_days: f32,
    pub alive: bool,
    pub death_cause: Option<DeathCause>,
    pub death_tick: Option<u64>,
    pub parent_a: Option<AgentId>,
    pub parent_b: Option<AgentId>,
    pub generation: u16,
    pub traits: InheritedTraits,
    /// Metabolic energy reserve in kcal (nominal 18,000 kcal, fatal at 0).
    pub energy_kcal: f32,
    /// Hydration reserve in liters (nominal 4.0 L, fatal at 0).
    pub water_liters: f32,
    /// Core body temperature in Kelvin (nominal 310.15 K = 37 C).
    pub body_temp_k: f32,
    pub health_0_1: f32,
    pub injury_0_1: f32,
    pub fatigue_0_1: f32,
    pub illness_load_0_1: f32,
    pub active_germ_idx: Option<u8>,
    /// Acquired immunity per germ species [0..1].
    pub immunity: [f32; 5],
    /// Days pregnant (Some(0..270)), real human 9-month gestation.
    pub pregnant_days: Option<f32>,
    pub partner_id: Option<AgentId>,
    pub carried_food_kg: f32,
    pub carried_water_l: f32,
    pub held_assembly_id: Option<AssemblyId>,
    pub drives: BodyDrives,
    pub mind: AgentMind,
    /// Isolated per-person SplitMix64 stream (PRD 6.1).
    pub rng: SplitMix64,
}

impl HumanAgent {
    pub fn new_founder(
        id: AgentId,
        pos: WorldPos,
        sex: HumanSex,
        mut rng: SplitMix64,
    ) -> Self {
        let traits = InheritedTraits::random_founder(&mut rng);
        let age_days = rng.range_f32(20.0 * 365.0, 28.0 * 365.0);
        Self {
            id,
            pos,
            sex,
            age_days,
            alive: true,
            death_cause: None,
            death_tick: None,
            parent_a: None,
            parent_b: None,
            generation: 0,
            traits,
            energy_kcal: 18_000.0,
            water_liters: 4.0,
            body_temp_k: 310.15,
            health_0_1: 1.0,
            injury_0_1: 0.0,
            fatigue_0_1: 0.1,
            illness_load_0_1: 0.0,
            active_germ_idx: None,
            immunity: [0.1; 5],
            pregnant_days: None,
            partner_id: None,
            carried_food_kg: 0.0,
            carried_water_l: 0.0,
            held_assembly_id: None,
            drives: BodyDrives::default(),
            mind: AgentMind::default(),
            rng,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_infant(
        id: AgentId,
        pos: WorldPos,
        sex: HumanSex,
        parent_a: AgentId,
        parent_b: AgentId,
        generation: u16,
        traits: InheritedTraits,
        rng: SplitMix64,
    ) -> Self {
        Self {
            id,
            pos,
            sex,
            age_days: 0.0,
            alive: true,
            death_cause: None,
            death_tick: None,
            parent_a: Some(parent_a),
            parent_b: Some(parent_b),
            generation,
            traits,
            energy_kcal: 6_000.0,
            water_liters: 2.0,
            body_temp_k: 310.15,
            health_0_1: 1.0,
            injury_0_1: 0.0,
            fatigue_0_1: 0.2,
            illness_load_0_1: 0.0,
            active_germ_idx: None,
            immunity: [0.05; 5],
            pregnant_days: None,
            partner_id: None,
            carried_food_kg: 0.0,
            carried_water_l: 0.0,
            held_assembly_id: None,
            drives: BodyDrives::default(),
            mind: AgentMind::default(),
            rng,
        }
    }

    #[inline]
    pub fn is_adult(&self) -> bool {
        self.age_days >= 16.0 * 365.0
    }

    pub fn is_valid(&self) -> bool {
        self.pos.is_valid()
            && self.age_days.is_finite()
            && self.age_days >= 0.0
            && self.energy_kcal.is_finite()
            && self.water_liters.is_finite()
            && self.body_temp_k.is_finite()
            && self.body_temp_k >= 2.7
            && self.health_0_1.is_finite()
            && self.injury_0_1.is_finite()
            && self.fatigue_0_1.is_finite()
            && self.illness_load_0_1.is_finite()
            && self.carried_food_kg.is_finite()
            && self.carried_food_kg >= 0.0
            && self.carried_water_l.is_finite()
            && self.carried_water_l >= 0.0
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u64(self.id.raw());
        hasher.write_f64(self.pos.x_m);
        hasher.write_f64(self.pos.y_m);
        hasher.write_i8(self.pos.layer);
        hasher.write_u8(self.sex as u8);
        hasher.write_f32(self.age_days);
        hasher.write_u8(u8::from(self.alive));
        hasher.write_u8(self.death_cause.map_or(255, |c| c as u8));
        hasher.write_u16(self.generation);
        self.traits.hash_into(hasher);
        hasher.write_f32(self.energy_kcal);
        hasher.write_f32(self.water_liters);
        hasher.write_f32(self.body_temp_k);
        hasher.write_f32(self.health_0_1);
        hasher.write_f32(self.injury_0_1);
        hasher.write_f32(self.fatigue_0_1);
        hasher.write_f32(self.illness_load_0_1);
        for im in self.immunity {
            hasher.write_f32(im);
        }
        hasher.write_f32(self.pregnant_days.unwrap_or(-1.0));
        hasher.write_f32(self.carried_food_kg);
        hasher.write_f32(self.carried_water_l);
        hasher.write_u64(self.held_assembly_id.map_or(0, AssemblyId::raw));
        self.mind.hash_into(hasher);
        hasher.write_u64(self.rng.state());
    }
}
