//! Warmth between bodies that touch.
//!
//! Skin pressed against skin no longer faces the open air, and heat passes straight from the warmer
//! body to the cooler one: through the flesh of one, the air caught between them and the flesh of
//! the other. How much that air lets through comes from its simulated molecules ([`StillAir`]).

use crate::body::flesh_resistance;
use crate::human::{CORE_SET_POINT_K, HumanAgent};
use smallvec::SmallVec;
use soc_core::WorldPos;
use soc_matter::{MaterialTable, chem, molecules::StillAir};
use soc_world::pair_exchange_j;

/// How near two people are when they press together (m).
const REACH_M: f64 = 0.8;
/// Air that hair, clothes and curves keep between two touching bodies (m).
const GAP_M: f64 = 0.001;
/// Share of a carried infant's skin that lies on the person who carries it: the front of its trunk
/// and limbs, by the body shares in Karlsson, "Skin to skin care: heat balance" (1996).
const CARRIED_SHARE: f64 = 0.3;
/// Extra water vapor that air over wet skin holds for each kelvin of warmth at 305 K (kg/(m^3 K)).
const VAPOR_PER_K: f64 = 1.79e-3;

/// Index of each touching person and the skin the two share (m^2).
pub type Touching = SmallVec<[(usize, f64); 4]>;

/// Whether this body wants the warmth of others. People press together when they start to feel
/// cold, and an infant is held close whenever it is cooler than it should be.
pub fn seeks_warmth(h: &HumanAgent) -> bool {
    let comfortable = if h.is_infant() { CORE_SET_POINT_K } else { CORE_SET_POINT_K - 0.3 };
    f64::from(h.body_temp_k) < comfortable
}

/// Who among `near` touches person `idx`, in index order.
pub fn touching(humans: &[HumanAgent], idx: usize, near: impl Iterator<Item = usize>) -> Touching {
    let h = &humans[idx];
    let close = |pos: WorldPos| pos.layer == h.pos.layer && pos.distance_2d_m(h.pos) <= REACH_M;
    let mut found: Touching = near
        .filter(|&i| i != idx && humans[i].alive && close(humans[i].pos))
        .map(|i| (i, 0.0))
        .collect();
    found.sort_unstable_by_key(|&(i, _)| i);
    // Huddling mammals leave n^(-1/4) of their skin bare in a group of n (Glancy and others, "How
    // self-organization can guide evolution", 2016). Each neighbor covers an equal part of the rest.
    let each = (1.0 - ((found.len() + 1) as f64).powf(-0.25)) / found.len().max(1) as f64;
    for (i, area_m2) in &mut found {
        let other = &humans[*i];
        let share = if carries(h, other) || carries(other, h) { CARRIED_SHARE } else { each };
        *area_m2 = share * h.surface_area_m2().min(other.surface_area_m2());
    }
    found
}

fn carries(carrier: &HumanAgent, infant: &HumanAgent) -> bool {
    infant.is_infant() && infant.guardian.or(infant.parent_a) == Some(carrier.id)
}

/// Share of the skin that still faces the open air.
pub fn bare_share(h: &HumanAgent, touching: &Touching) -> f64 {
    let covered: f64 = touching.iter().map(|&(_, area_m2)| area_m2).sum();
    (1.0 - covered / h.surface_area_m2()).max(0.0)
}

/// Heat that passes between two bodies per kelvin (W/K) through `area_m2` of touching skin.
fn conductance_w_k(h: &HumanAgent, other: &HumanAgent, area_m2: f64, wet: bool) -> f64 {
    let air = StillAir::get();
    // Between wet skins, water leaves the warm one and settles on the cool one, and each molecule
    // brings along the heat that set it free.
    let by_water = if wet { air.water_m2_s * VAPOR_PER_K * chem::WATER_LATENT_J_PER_KG } else { 0.0 };
    let gap = GAP_M / (air.conductivity_w_m_k + by_water);
    area_m2 / (flesh_resistance(h) + gap + flesh_resistance(other))
}

/// Warmth that flows into `h` from `other` right now (W).
pub fn warmth_w(h: &HumanAgent, other: &HumanAgent, area_m2: f64, wet: bool) -> f64 {
    conductance_w_k(h, other, area_m2, wet) * f64::from(other.body_temp_k - h.body_temp_k)
}

/// Pass heat between two bodies that share `area_m2` of skin for `dt_s`. Returns the heat `h` gains
/// (J), which is exactly what `other` loses.
pub fn share_warmth(h: &mut HumanAgent, other: &mut HumanAgent, area_m2: f64, wet: bool, dt_s: f64, table: &MaterialTable) -> f64 {
    // When both seek warmth, each one's own step passes on half of the heat.
    let half = if seeks_warmth(other) { 0.5 } else { 1.0 };
    let conductance = half * conductance_w_k(h, other, area_m2, wet);
    let (c_h, c_other) = (h.heat_capacity_j_k(table), other.heat_capacity_j_k(table));
    let gained = pair_exchange_j(h.heat_j, c_h, other.heat_j, c_other, conductance, dt_s);
    h.heat_j += gained;
    other.heat_j -= gained;
    h.sync(table);
    other.sync(table);
    gained
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::body::step_thermal_coupled_into_ledger;
    use crate::human::{BASAL_POWER_W, HumanSex, InheritedTraits, nominal_body_kg};
    use soc_core::{AgentId, ClimatePreset, MassLedger, SplitMix64};
    use soc_world::{FineRegion, WorldPatch};

    fn mother_and_newborn(newborn_k: f64, table: &MaterialTable) -> Vec<HumanAgent> {
        let (pos, mut rng) = (WorldPos::new(8.0, 8.0, 0), SplitMix64::new(4));
        let mother = HumanAgent::new_founder(AgentId::new(1), pos, HumanSex::Female, rng, table);
        let traits = InheritedTraits::random_founder(&mut rng);
        let (tissue, water) = nominal_body_kg(traits.stature, 0.0);
        let mut newborn = HumanAgent::new_infant(
            AgentId::new(2), pos, HumanSex::Male, AgentId::new(1), AgentId::new(9), 1, traits, tissue, water, 0.0, rng, table,
        );
        newborn.heat_j = newborn.heat_capacity_j_k(table) * newborn_k;
        newborn.sync(table);
        vec![mother, newborn]
    }

    fn room(temp_k: f64) -> WorldPatch {
        let mut patch = FineRegion::generate(4, 16.0, ClimatePreset::Mild, 1.0, &mut SplitMix64::new(9)).patches[0].clone();
        patch.air.wind_x_m_s = 0.0;
        patch.air.wind_y_m_s = 0.0;
        patch.heat_j = patch.heat_capacity_j_k() * temp_k;
        patch.sync();
        patch
    }

    /// Let the newborn live for an hour in minute steps, on its mother or alone. Returns how much
    /// warmer it gets (K) and the heat it takes from her (J).
    fn an_hour(on_mother: bool, table: &MaterialTable) -> (f64, f64) {
        let mut people = mother_and_newborn(309.45, table);
        let mut patch = room(296.85);
        let start = f64::from(people[1].body_temp_k);
        let mut from_mother = 0.0;
        for _ in 0..60 {
            let touching = if on_mother { touching(&people, 1, 0..2) } else { Touching::new() };
            let bare = bare_share(&people[1], &touching);
            let size = people[1].size_factor();
            // A towel covers everything but the head, which is 21% of a newborn's skin.
            let towel = (bare - 0.19) / bare;
            step_thermal_coupled_into_ledger(
                &mut people[1], &mut patch, &mut MassLedger::default(), 0.0, false, 0.16, towel, 0.0, bare,
                BASAL_POWER_W * size.powf(0.75), 0.9 / 86_400.0 * size, 60.0, table,
            );
            for (other, area_m2) in touching {
                let [newborn, mother] = people.get_disjoint_mut([1, other]).unwrap();
                from_mother += share_warmth(newborn, mother, area_m2, false, 60.0, table);
            }
        }
        (f64::from(people[1].body_temp_k) - start, from_mother)
    }

    /// Nine cool newborns lay on their mothers' chests for an hour, in a room at 23.7 C and with a
    /// towel over all but their heads. They warmed from 36.3 C by 0.7 C, give or take 0.4, mostly
    /// because they lost less heat and only a little by taking it from her (Karlsson, 1996).
    #[test]
    fn a_cool_newborn_warms_on_its_mother_as_measured() {
        let table = MaterialTable::builtin().unwrap();
        let (warmed, from_mother) = an_hour(true, table);
        let (alone, _) = an_hour(false, table);
        println!("on the mother +{warmed:.2} K, {from_mother:.0} J of it hers; alone {alone:+.2} K");
        assert!((0.3..=1.1).contains(&warmed), "warmed by {warmed} K");
        assert!(warmed > alone + 0.2, "alone it changed by {alone} K");
        let stored = warmed * mother_and_newborn(309.45, table)[1].heat_capacity_j_k(table);
        assert!(from_mother > 0.0 && from_mother < 0.5 * stored, "{from_mother} J of {stored} J");
    }

    #[test]
    fn warmth_moves_from_the_warm_body_to_the_cool_one_and_none_is_lost() {
        let table = MaterialTable::builtin().unwrap();
        let gain = |wet: bool, dt_s: f64| {
            let mut people = mother_and_newborn(305.0, table);
            let (_, area_m2) = touching(&people, 1, 0..2)[0];
            let before = people[0].heat_j + people[1].heat_j;
            let [mother, newborn] = people.get_disjoint_mut([0, 1]).unwrap();
            let gained = share_warmth(newborn, mother, area_m2, wet, dt_s, table);
            assert!((people[0].heat_j + people[1].heat_j - before).abs() < 1e-12 * before);
            assert!(people[1].body_temp_k <= people[0].body_temp_k);
            gained
        };
        assert!(gain(false, 60.0) > 0.0);
        assert!(gain(true, 60.0) > 1.05 * gain(false, 60.0), "water carries heat between wet skins");
        // However long the step, warmth never flows back uphill.
        assert!(gain(false, 14.0 * 86_400.0) < 5.2 * mother_and_newborn(305.0, table)[1].heat_capacity_j_k(table));
    }

    #[test]
    fn a_larger_huddle_leaves_less_skin_bare() {
        let table = MaterialTable::builtin().unwrap();
        let mut people: Vec<HumanAgent> = (1..=5)
            .map(|i| HumanAgent::new_founder(AgentId::new(i), WorldPos::new(8.0, 8.0, 0), HumanSex::Female, SplitMix64::new(3), table))
            .collect();
        let bare = |people: &[HumanAgent], n: usize| bare_share(&people[0], &touching(people, 0, 0..n));
        assert_eq!(bare(&people, 1), 1.0);
        for n in 2..=5 {
            assert!((bare(&people, n) - (n as f64).powf(-0.25)).abs() < 1e-9);
        }
        people[1].pos.x_m += 1.0;
        assert_eq!(bare(&people, 2), 1.0, "someone a step away does not touch");
    }
}
