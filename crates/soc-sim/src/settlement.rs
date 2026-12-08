//! Summarized settlements (PRD 8.4, Milestone 4): a cheaper mode for far-away groups.
//!
//! A summarized settlement holds the group's actual people, goods and rules, so people, goods
//! and knowledge are conserved exactly. Instead of thinking and acting every few minutes, each
//! person only lives on what the group has stored: the same body physics as the full
//! simulation (metabolism, digestion, breath and sweat, heat exchange with the air), stepped at
//! the macro cadence, eating and drinking from the group's goods. Nothing is learned and nothing
//! is made while summarized; expanding the settlement puts everyone and everything back.

use crate::body;
use crate::engine::{edible_energy_j, remove_depleted_parts};
use crate::human::{DEHYDRATION_FLOOR, DeathCause, HumanAgent, STARVATION_FLOOR, TISSUE};
use serde::{Deserialize, Serialize};
use soc_core::{AgentId, CanonicalHasher, Inventory, SettlementId, WorldPos};
use soc_matter::MaterialTable;
use soc_objects::AssemblyInstance;
use soc_world::{ReactionTerms, WorldPatch};

/// Body physics step inside a summarized settlement (s).
const SETTLEMENT_SUBSTEP_S: f64 = 600.0;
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

    pub(crate) fn is_valid(&self) -> bool {
        self.pos.is_valid()
            && self.people.iter().all(HumanAgent::is_valid)
            && self.goods.iter().all(AssemblyInstance::is_valid)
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
    pub(crate) fn step_macro(
        &mut self,
        dt_s: f64,
        tick: u64,
        patch: &mut WorldPatch,
        table: &MaterialTable,
    ) -> (Vec<ReactionTerms>, Vec<(AgentId, DeathCause)>) {
        let mut reactions = Vec::new();
        let mut deaths = Vec::new();
        if dt_s <= 0.0 {
            return (reactions, deaths);
        }
        let shelter = self.goods.iter()
            .filter(|a| a.holder.is_none())
            .filter_map(|a| a.enclosure)
            .filter(|e| e.can_shelter_person())
            .max_by(|a, b| a.insulation_r.total_cmp(&b.insulation_r));
        let wind = if shelter.is_some() { 0.0 } else { f64::from(patch.air.wind_speed_m_s()) };
        let wet = patch.air.rain_mm_hr > 0.5 && shelter.is_none_or(|e| e.rain_shield_0_1 < 0.5);
        let shelter_r = shelter.map_or(0.0, |e| f64::from(e.insulation_r) * 0.5);
        let n_sub = (dt_s / SETTLEMENT_SUBSTEP_S).ceil().max(1.0) as usize;
        let sdt = dt_s / n_sub as f64;
        for i in 0..self.people.len() {
            if !self.people[i].alive {
                continue;
            }
            for _ in 0..n_sub {
                self.eat_and_drink(i, patch, table);
                let h = &mut self.people[i];
                let size = h.size_factor();
                let basal_w = crate::human::BASAL_POWER_W * size.powf(0.75) * (1.0 + 0.3 * f64::from(h.illness_load_0_1));
                let (shiver_w, sweat_kg_s) = body::thermoregulation(h);
                let g = body::core_to_air_conductance_w_k(h, wind, wet, 0.0, 0.0, shelter_r);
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
            let cause = if h.tissue_ratio() <= STARVATION_FLOOR {
                DeathCause::Starvation
            } else if h.water_ratio() <= DEHYDRATION_FLOOR {
                DeathCause::Dehydration
            } else if h.body_temp_k <= 297.0 || h.body_temp_k >= 316.5 {
                DeathCause::Thermal
            } else {
                continue;
            };

            // The coarse patch retains the remains as material deposits.
            for (id, fraction) in TISSUE {
                patch.ground.add_deposit(id, fraction * (h.tissue_kg + h.fetus_kg));
            }
            for (id, kg) in h.gut.drain(..) {
                patch.ground.add_deposit(id, kg);
            }
            patch.ground.soil_water_kg += h.water_kg;
            patch.add_heat(h.heat_j);
            h.tissue_kg = 0.0;
            h.fetus_kg = 0.0;
            h.water_kg = 0.0;
            h.heat_j = 0.0;
            h.alive = false;
            h.pregnant_days = None;
            h.death_cause = Some(cause);
            h.death_tick = Some(tick);
            for a in self.goods.iter_mut().filter(|a| a.holder == Some(h.id)) {
                a.holder = None;
            }
            deaths.push((h.id, cause));
        }
        self.goods.retain_mut(|a| !remove_depleted_parts(a, patch));
        (reactions, deaths)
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
