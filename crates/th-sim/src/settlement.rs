//! Summarized settlements (PRD 8.4, Milestone 4): a cheaper mode for far-away groups.
//!
//! A summarized settlement holds the group's actual people, goods and rules, so people, goods
//! and knowledge are conserved exactly. Instead of thinking and acting every few minutes, each
//! person only lives on what the group has stored: the same body physics as the full
//! simulation (metabolism, digestion, breath and sweat, heat exchange with the air), stepped at
//! the macro cadence, eating and drinking from the group's goods. Nothing is learned and nothing
//! is made while summarized; expanding the settlement puts everyone and everything back.

use crate::body;
use crate::engine::edible_energy_j;
use crate::human::{DeathCause, HumanAgent};
use serde::{Deserialize, Serialize};
use th_core::{CanonicalHasher, Inventory, SettlementId, WorldPos};
use th_materials::MaterialTable;
use th_objects::AssemblyInstance;
use th_world::{ReactionTerms, WorldPatch};

/// Body physics step inside a summarized settlement (s).
const SETTLEMENT_SUBSTEP_S: f64 = 600.0;
/// Wall and roof insulation a settled group is assumed to sleep under is not assumed: they
/// exchange heat with the air like anyone resting in the open, unless their goods include an
/// enclosure.
const NO_SHELTER_R: f64 = 0.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SummarizedSettlement {
    pub id: SettlementId,
    pub pos: WorldPos,
    /// The group's people, unchanged except for what their bodies do while summarized.
    pub people: Vec<HumanAgent>,
    /// Everything the group carries or keeps where it lives.
    pub goods: Vec<AssemblyInstance>,
    /// Decoded symbols this settlement has received over a real signal link.
    pub symbols_received: u64,
    pub signal_range_m: f32,
    pub signal_bitrate_bps: f64,
}

impl SummarizedSettlement {
    pub fn new(id: SettlementId, pos: WorldPos, people: Vec<HumanAgent>, goods: Vec<AssemblyInstance>) -> Self {
        Self {
            id,
            pos,
            people,
            goods,
            symbols_received: 0,
            signal_range_m: 0.0,
            signal_bitrate_bps: 0.0,
        }
    }

    pub fn population(&self) -> u32 {
        self.people.iter().filter(|h| h.alive).count() as u32
    }

    /// Distinct rules held by the living, by rule id and holder.
    pub fn rule_count(&self) -> usize {
        self.people.iter().filter(|h| h.alive).map(|h| h.mind.rule_bank.active_count()).sum()
    }

    pub fn add_to_inventory(&self, inv: &mut Inventory) {
        for h in &self.people {
            h.add_to_inventory(inv);
        }
        for a in &self.goods {
            a.add_to_inventory(inv);
        }
    }

    pub fn stored_energy_j(&self, table: &MaterialTable) -> f64 {
        let people: f64 = self.people.iter().map(|h| h.stored_energy_j(table)).sum();
        let goods: f64 = self.goods.iter().map(|a| a.total_thermal_energy_j(table) + a.total_chemical_energy_j(table)).sum();
        people + goods
    }

    /// Live `dt_s` on stored food and water. Returns the reactions the bodies ran, already
    /// applied to the stores, for the mass ledger.
    pub fn step_macro(&mut self, dt_s: f64, patch: &mut WorldPatch, table: &MaterialTable) -> Vec<ReactionTerms> {
        let mut reactions = Vec::new();
        if dt_s <= 0.0 {
            return reactions;
        }
        let wind = f64::from(patch.air.wind_speed_m_s());
        let n_sub = (dt_s / SETTLEMENT_SUBSTEP_S).ceil().max(1.0) as usize;
        let sdt = dt_s / n_sub as f64;
        for i in 0..self.people.len() {
            if !self.people[i].alive || self.people[i].is_infant() {
                continue;
            }
            for _ in 0..n_sub {
                self.eat_and_drink(i, patch, table);
                let h = &mut self.people[i];
                let size = h.size_factor();
                let basal_w = crate::human::BASAL_POWER_W * size.powf(0.75) * (1.0 + 0.3 * f64::from(h.illness_load_0_1));
                let (shiver_w, sweat_kg_s) = body::thermoregulation(h);
                let g = body::core_to_air_conductance_w_k(h, wind, false, 0.0, 0.0, NO_SHELTER_R);
                let (r, _) = body::metabolize(h, patch, (basal_w + shiver_w) * sdt, table);
                reactions.extend(r);
                reactions.extend(body::digest(h, patch, sdt, table));
                let insensible = 0.9 / 86_400.0 * size * sdt;
                body::evaporate(h, patch, insensible + sweat_kg_s * sdt, table);
                body::exchange_with_patch(h, patch, g, sdt, table);
            }
            let h = &mut self.people[i];
            let (_, nw) = h.nominal_kg();
            if h.water_kg > nw {
                let excess = (h.water_kg - nw) * (dt_s / 3600.0).min(1.0);
                body::excrete_water(h, patch, excess, table);
            }
            h.age_days += dt_s / 86_400.0;
            if h.tissue_ratio() <= 0.05 {
                h.alive = false;
                h.death_cause = Some(DeathCause::Starvation);
            } else if h.water_ratio() <= 0.8 {
                h.alive = false;
                h.death_cause = Some(DeathCause::Dehydration);
            }
        }
        // Emptied goods are gone: what little is left of them goes to the ground.
        self.goods.retain_mut(|a| {
            a.parts.retain(|p| {
                if p.dry_kg() > 1e-9 {
                    return true;
                }
                patch.ground.soil_water_kg += p.water_kg;
                patch.add_heat(p.heat_j);
                false
            });
            if a.parts.is_empty() {
                for j in &a.joints {
                    for s in 0..4 {
                        if j.binding_mix.mat_ids[s] != 0 {
                            patch
                                .ground
                                .add_deposit(j.binding_mix.mat_ids[s], f64::from(j.binding_mass_kg) * f64::from(j.binding_mix.mass_fracs[s]));
                        }
                    }
                }
                return false;
            }
            a.joints.retain(|j| (j.part_a_idx as usize) < a.parts.len() && (j.part_b_idx as usize) < a.parts.len());
            true
        });
        reactions
    }

    /// A hungry person eats a bite of the group's soft, sweet-tasting food; a thirsty one drinks
    /// from what holds free water.
    fn eat_and_drink(&mut self, i: usize, patch: &mut WorldPatch, table: &MaterialTable) {
        let h = &self.people[i];
        if h.fed_ratio(table) < 1.0 && h.gut_room_kg() > 0.05 {
            let room = h.gut_room_kg();
            let pick = self.goods.iter().enumerate().find_map(|(ai, a)| {
                a.parts.iter().enumerate().find_map(|(k, p)| {
                    let ok = edible_energy_j(p, table) > 0.0 && !body::tastes_bitter(p, table) && body::chewable(&p.effective_props(table));
                    ok.then_some((ai, k))
                })
            });
            if let Some((ai, k)) = pick {
                let part = &mut self.goods[ai].parts[k];
                let frac = (room.min(0.3) / part.total_kg().max(1e-9)).min(1.0);
                let slice = part.take_fraction(frac);
                let food: Vec<(u16, f64)> = slice.comp.iter().copied().filter(|&(id, kg)| id != 0 && kg > 0.0).collect();
                let meal = body::eat(&mut self.people[i], &food, slice.water_kg, slice.heat_j, table);
                for &(id, kg) in &meal.waste {
                    patch.ground.add_deposit(id, kg);
                }
            }
        }
        if self.people[i].water_ratio() < 0.97 {
            let want = self.people[i].nominal_kg().1 * (1.0 - self.people[i].water_ratio());
            for a in &mut self.goods {
                for p in &mut a.parts {
                    if p.free_liquid_kg() > 0.0 {
                        let got = body::drink_from_part(&mut self.people[i], p, want, table);
                        if got > 0.0 {
                            return;
                        }
                    }
                }
            }
        }
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u64(self.id.raw());
        hasher.write_f64(self.pos.x_m);
        hasher.write_f64(self.pos.y_m);
        hasher.write_u32(self.people.len() as u32);
        for h in &self.people {
            h.hash_into(hasher);
        }
        hasher.write_u32(self.goods.len() as u32);
        for a in &self.goods {
            a.hash_into(hasher);
        }
        hasher.write_u64(self.symbols_received);
        hasher.write_f32(self.signal_range_m);
        hasher.write_f64(self.signal_bitrate_bps);
    }
}
