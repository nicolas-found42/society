//! Observer records of occupied ground, dwellings, shared goods and repeated encounters.
use crate::{HumanAgent, Simulation};
use serde::{Deserialize, Serialize};
use soc_core::{AssemblyId, CanonicalHasher};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BandProfile {
    pub population: u32,
    pub occupied_shelters: u32,
    pub tier: u8,
    pub wealth_gini: f32,
    pub unrest: f32,
    pub gatherings: u32,
    pub relief: u32,
    pub thefts: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BandRelation {
    pub exchanges: [u32; 2],
    pub raids: u32,
    pub goodwill: f32,
    pub weariness: f32,
    pub truce_days: f32,
    pub allied: bool,
}

impl BandRelation {
    fn exchange(&mut self, direction: usize) {
        self.exchanges[direction] = self.exchanges[direction].saturating_add(1);
        self.goodwill = (self.goodwill + 0.16).min(1.0);
        if self.goodwill >= 0.6 && self.exchanges.iter().all(|&n| n >= 2) {
            self.allied = true;
        }
    }

    fn raid(&mut self) {
        self.raids = self.raids.saturating_add(1);
        self.goodwill = (self.goodwill - 0.35).max(-1.0);
        self.weariness = (self.weariness + 0.25).min(1.0);
        self.allied &= self.goodwill > 0.0;
        if self.weariness >= 0.7 {
            self.truce_days = 30.0;
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CivicState {
    pub bands: BTreeMap<u16, BandProfile>,
    pub relations: BTreeMap<(u16, u16), BandRelation>,
    pub territory: BTreeMap<u32, u16>,
    /// The last observed band in each shelter. None means it was seen vacant.
    dwellings: BTreeMap<AssemblyId, Option<u16>>,
    pub reused_shelters: u32,
    pub market_exchanges: u32,
}

impl CivicState {
    fn key(a: u16, b: u16) -> (u16, u16) {
        (a.min(b), a.max(b))
    }

    pub fn truce(&self, a: u16, b: u16) -> bool {
        self.relations
            .get(&Self::key(a, b))
            .is_some_and(|r| r.truce_days > 0.0 || r.allied)
    }

    pub fn trade(&mut self, from: u16, to: u16, relief: bool) -> bool {
        if relief {
            self.bands.entry(from).or_default().relief += 1;
        } else {
            self.market_exchanges += 1;
        }
        if from == to {
            return false;
        }
        let r = self.relations.entry(Self::key(from, to)).or_default();
        let before = r.allied;
        r.exchange(usize::from(from > to));
        !before && r.allied
    }

    pub fn dispute(&mut self, from: u16, to: u16, border: bool) -> bool {
        let band = self.bands.entry(from).or_default();
        band.thefts += 1;
        band.unrest = (band.unrest + 0.12).min(1.0);
        if from == to || !border {
            return false;
        }
        let r = self.relations.entry(Self::key(from, to)).or_default();
        let previous = r.truce_days;
        r.raid();
        r.truce_days > previous
    }

    /// A federation is the connected set of bands with reciprocal standing agreements.
    pub fn federations(&self) -> Vec<Vec<u16>> {
        let mut groups = Vec::new();
        let mut seen = BTreeSet::new();
        for &(a, b) in self.relations.keys() {
            for start in [a, b] {
                if !seen.insert(start) {
                    continue;
                }
                let mut members = vec![start];
                let mut next = 0;
                while next < members.len() {
                    let member = members[next];
                    next += 1;
                    for (&(left, right), r) in &self.relations {
                        if !r.allied {
                            continue;
                        }
                        let peer = if left == member {
                            right
                        } else if right == member {
                            left
                        } else {
                            continue;
                        };
                        if seen.insert(peer) {
                            members.push(peer);
                        }
                    }
                }
                if members.len() >= 2 {
                    members.sort_unstable();
                    groups.push(members);
                }
            }
        }
        groups
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_u32(self.bands.len() as u32);
        for (&id, b) in &self.bands {
            h.write_u16(id);
            h.write_u32(b.population);
            h.write_u32(b.occupied_shelters);
            h.write_u8(b.tier);
            h.write_f32(b.wealth_gini);
            h.write_f32(b.unrest);
            h.write_u32(b.gatherings);
            h.write_u32(b.relief);
            h.write_u32(b.thefts);
        }
        h.write_u32(self.relations.len() as u32);
        for (&(a, b), r) in &self.relations {
            h.write_u16(a);
            h.write_u16(b);
            h.write_u32(r.exchanges[0]);
            h.write_u32(r.exchanges[1]);
            h.write_u32(r.raids);
            h.write_f32(r.goodwill);
            h.write_f32(r.weariness);
            h.write_f32(r.truce_days);
            h.write_u8(r.allied as u8);
        }
        h.write_u32(self.territory.len() as u32);
        for (&p, &band) in &self.territory {
            h.write_u32(p);
            h.write_u16(band);
        }
        h.write_u32(self.dwellings.len() as u32);
        for (id, band) in &self.dwellings {
            h.write_u64(id.raw());
            h.write_u32(band.map_or(u32::MAX, u32::from));
        }
        h.write_u32(self.reused_shelters);
        h.write_u32(self.market_exchanges);
    }
}

fn gini(holdings: &mut [f64]) -> f32 {
    let sum: f64 = holdings.iter().sum();
    if sum <= 0.0 {
        return 0.0;
    }
    holdings.sort_by(f64::total_cmp);
    let n = holdings.len() as f64;
    (holdings
        .iter()
        .enumerate()
        .map(|(i, &v)| (2.0 * (i + 1) as f64 - n - 1.0) * v)
        .sum::<f64>()
        / (n * sum)) as f32
}

fn tier(population: u32, homes: u32) -> u8 {
    [(1, 1), (4, 2), (8, 4), (15, 8), (25, 12)]
        .iter()
        .take_while(|&&(p, h)| population >= p && homes >= h)
        .count() as u8
}

pub(crate) fn census(sim: &mut Simulation, days: f32) {
    let mut holdings = BTreeMap::new();
    for a in &sim.assemblies {
        if let Some(owner) = a.holder.or(a.worn_by.map(|(id, _)| id)) {
            *holdings.entry(owner).or_insert(0.0) += a.total_mass_kg();
        }
    }
    let mut wealth = BTreeMap::<u16, Vec<f64>>::new();
    let mut occupied = BTreeMap::<u32, BTreeMap<u16, u32>>::new();
    for h in sim.humans.iter().filter(|h| h.alive) {
        wealth
            .entry(h.band_id)
            .or_default()
            .push(holdings.get(&h.id).copied().unwrap_or_default());
        let p = sim.region.patch_index_at_pos(h.pos.x_m, h.pos.y_m) as u32;
        *occupied.entry(p).or_default().entry(h.band_id).or_default() += 1;
    }
    // Summarized residents still own their goods and are included in their band's census.
    for settlement in &sim.settlements {
        let mut goods = BTreeMap::new();
        for a in &settlement.goods {
            if let Some(owner) = a.holder.or(a.worn_by.map(|(id, _)| id)) {
                *goods.entry(owner).or_insert(0.0) += a.total_mass_kg();
            }
        }
        for h in settlement.people.iter().filter(|h| h.alive) {
            wealth
                .entry(h.band_id)
                .or_default()
                .push(goods.get(&h.id).copied().unwrap_or_default());
        }
    }
    for b in sim.civic.bands.values_mut() {
        b.population = 0;
        b.occupied_shelters = 0;
        b.tier = 0;
        b.wealth_gini = 0.0;
    }
    for (pi, counts) in occupied {
        if let Some((&winner, _)) = counts
            .iter()
            .max_by_key(|&(id, n)| (*n, std::cmp::Reverse(id)))
        {
            sim.civic.territory.insert(pi, winner);
        }
    }
    let mut changes = Vec::new();
    let mut shelters = BTreeSet::new();
    for a in sim
        .assemblies
        .iter()
        .filter(|a| !a.is_carried_or_worn() && a.structural_condition_0_1 > 0.25)
    {
        let Some(c) = a.cavity.filter(|c| c.can_shelter_person()) else {
            continue;
        };
        shelters.insert(a.instance_id);
        let residents: Vec<&HumanAgent> = sim
            .humans
            .iter()
            .filter(|h| h.alive && c.contains_pos(a.pos, h.pos))
            .collect();
        let tenant = residents.first().map(|h| h.band_id);
        if let Some(id) = tenant {
            let band = sim.civic.bands.entry(id).or_default();
            band.occupied_shelters += 1;
            if sim.civic.dwellings.get(&a.instance_id) == Some(&None) {
                sim.civic.reused_shelters += 1;
                changes.push(format!(
                    "Band {id} occupied vacant shelter {}",
                    a.instance_id.raw()
                ));
            }
        }
        if tenant.is_some() || sim.civic.dwellings.contains_key(&a.instance_id) {
            sim.civic.dwellings.insert(a.instance_id, tenant);
        }
    }
    sim.civic.dwellings.retain(|id, _| shelters.contains(id));
    for (id, mut values) in wealth {
        let b = sim.civic.bands.entry(id).or_default();
        b.population = values.len() as u32;
        b.wealth_gini = gini(&mut values);
        b.tier = tier(b.population, b.occupied_shelters);
        let hungry = sim
            .humans
            .iter()
            .filter(|h| h.alive && h.band_id == id && h.intero.energy_deficit > 0.5)
            .count();
        let pressure = b.wealth_gini * hungry as f32 / b.population as f32;
        b.unrest = (b.unrest + (pressure - b.unrest) * (days / 14.0).min(1.0)).clamp(0.0, 1.0);
    }
    for r in sim.civic.relations.values_mut() {
        r.truce_days = (r.truce_days - days).max(0.0);
        r.weariness = (r.weariness - days / 90.0).max(0.0);
    }
    for message in changes {
        sim.push_causal_event(None, None, None, message);
    }
}

/// People meeting around a fixed shelter or hearth at dusk remember their neighbors.
pub(crate) fn gather_at_dusk(sim: &mut Simulation) {
    let mut met = BTreeSet::new();
    let mut gatherings = Vec::new();
    for site in sim.assemblies.iter().filter(|a| {
        !a.is_carried_or_worn()
            && (a.is_burning() || a.cavity.is_some_and(|c| c.can_shelter_person()))
    }) {
        let group: Vec<_> = sim
            .humans
            .iter()
            .enumerate()
            .filter(|(_, h)| {
                h.alive
                    && !met.contains(&h.id)
                    && h.intero.energy_deficit < 0.5
                    && h.intero.threat_arousal < 0.4
                    && h.pos.layer == site.pos.layer
                    && h.pos.distance_2d_m(site.pos) <= 4.0
            })
            .map(|(i, h)| (i, h.id))
            .collect();
        if group.len() < 3 {
            continue;
        }
        let mut bands = BTreeSet::new();
        for &(i, id) in &group {
            let h = &mut sim.humans[i];
            for &(_, peer) in &group {
                if peer != id {
                    h.mind.peers.touch(peer, 0.0, 0.05);
                }
            }
            h.mind.affect.arousal *= 0.85;
            met.insert(id);
            bands.insert(h.band_id);
        }
        for id in bands {
            sim.civic.bands.entry(id).or_default().gatherings += 1;
        }
        gatherings.push((site.instance_id, group.len()));
    }
    for (site, count) in gatherings {
        sim.push_causal_event(
            None,
            None,
            Some(site),
            format!("{count} people gathered at dusk"),
        );
    }
}

/// Resolve an attempted hand-to-hand transfer using only people and goods in reach.
pub(crate) fn exchange(
    sim: &mut Simulation,
    actor: usize,
    asking: bool,
    table: &soc_matter::MaterialTable,
) -> bool {
    let h = &sim.humans[actor];
    let from = h.band_id;
    let pos = h.pos;
    let id = h.id;
    let food = |a: &soc_objects::AssemblyInstance| {
        a.parts
            .iter()
            .any(|p| crate::engine::edible_energy_j(p, table) > 0.0)
    };
    let held = sim.held_indices(id);
    let nearby: Vec<_> = sim
        .nearby_human_indices(pos, crate::engine::REACH_M * 2.5)
        .unwrap_or_else(|| (0..sim.humans.len()).collect())
        .into_iter()
        .filter(|&j| {
            let other = &sim.humans[j];
            j != actor
                && other.alive
                && other.pos.layer == pos.layer
                && other.pos.distance_2d_m(pos) <= crate::engine::REACH_M * 2.5
        })
        .collect();
    let mine = h.tissue_ratio();
    let recipient = nearby
        .iter()
        .copied()
        .filter(|&j| sim.humans[j].tissue_ratio() < mine)
        .min_by(|&a, &b| {
            sim.humans[a]
                .tissue_ratio()
                .total_cmp(&sim.humans[b].tissue_ratio())
                .then(sim.humans[a].id.cmp(&sim.humans[b].id))
        });
    if !asking
        && let Some(j) = recipient
        && let Some(&ai) = held.iter().find(|&&i| food(&sim.assemblies[i]))
        && crate::operators::can_carry(sim, j, sim.assemblies[ai].total_mass_kg())
    {
        deliver(sim, actor, j, ai);
        let allied = sim.civic.trade(from, sim.humans[j].band_id, true);
        sim.push_causal_event(
            None,
            Some(id),
            Some(sim.assemblies[ai].instance_id),
            format!(
                "Band {from} supplied food to band {}",
                sim.humans[j].band_id
            ),
        );
        announce_alliance(sim, from, sim.humans[j].band_id, allied);
        return true;
    }
    if !asking || mine > 0.96 || held.iter().any(|&i| food(&sim.assemblies[i])) {
        return false;
    }
    for j in nearby {
        let other = &sim.humans[j];
        let to = other.band_id;
        let oid = other.id;
        if other.tissue_ratio() <= mine {
            continue;
        }
        let goods = sim.held_indices(oid);
        let Some(&ai) = goods.iter().find(|&&i| food(&sim.assemblies[i])) else {
            continue;
        };
        if !crate::operators::can_carry(sim, actor, sim.assemblies[ai].total_mass_kg()) {
            continue;
        }
        let offered = held.iter().copied().find(|&i| {
            !food(&sim.assemblies[i])
                && crate::operators::can_carry(sim, j, sim.assemblies[i].total_mass_kg())
        });
        if let Some(payment) = offered {
            deliver(sim, actor, j, payment);
            deliver(sim, j, actor, ai);
            let ally1 = sim.civic.trade(from, to, false);
            // One barter, two physical deliveries.
            let ally2 = if from != to {
                let r = sim
                    .civic
                    .relations
                    .get_mut(&CivicState::key(from, to))
                    .expect("trade established relation");
                let old = r.allied;
                r.exchange(usize::from(to > from));
                !old && r.allied
            } else {
                false
            };
            sim.push_causal_event(
                None,
                Some(id),
                Some(sim.assemblies[ai].instance_id),
                format!("Bands {from} and {to} exchanged held goods for food"),
            );
            announce_alliance(sim, from, to, ally1 || ally2);
            return true;
        }
        let patch = sim.region.patch_index_at_pos(pos.x_m, pos.y_m) as u32;
        let border = sim.civic.territory.get(&patch) == Some(&to) && from != to;
        let trust = sim.humans[actor]
            .mind
            .peers
            .get(oid)
            .map_or(0.0, |r| r.familiarity_0_1);
        let unrest = sim.civic.bands.get(&from).map_or(0.0, |b| b.unrest);
        if mine >= 0.76 + 0.1 * f64::from(unrest) || trust > 0.3 || sim.civic.truce(from, to) {
            continue;
        }
        sim.set_holder(ai, Some(id));
        sim.move_assembly(ai, pos);
        sim.humans[j].mind.affect.witness_conflict(0.5);
        let truce = sim.civic.dispute(from, to, border);
        let name = if border { "Border raid" } else { "Theft" };
        sim.push_causal_event(
            None,
            Some(id),
            Some(sim.assemblies[ai].instance_id),
            format!("{name}: food taken from agent {}", oid.raw()),
        );
        if truce {
            sim.push_causal_event(
                None,
                None,
                None,
                format!("Bands {from} and {to} entered a truce after repeated losses"),
            );
        }
        return true;
    }
    false
}

fn deliver(sim: &mut Simulation, giver: usize, recipient: usize, item: usize) {
    let a = sim.humans[giver].id;
    let b = sim.humans[recipient].id;
    sim.set_holder(item, Some(b));
    sim.move_assembly(item, sim.humans[recipient].pos);
    sim.humans[giver].mind.peers.touch(b, 0.0, 0.14);
    sim.humans[recipient].mind.peers.touch(a, 0.0, 0.20);
}

fn announce_alliance(sim: &mut Simulation, a: u16, b: u16, changed: bool) {
    if changed {
        sim.push_causal_event(
            None,
            None,
            None,
            format!("Bands {a} and {b} reached a standing agreement after reciprocal deliveries"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soc_core::{PartId, ScenarioConfig, SeedSpec, WorldPos};
    use soc_matter::{MaterialTable, archetype_sample};
    use soc_objects::{PartGeometry, PhysicalPart};

    fn neighbors() -> Simulation {
        let mut s = Simulation::new(ScenarioConfig {
            seed: SeedSpec::Fixed(12),
            fine_grid_size: 16,
            ..Default::default()
        })
        .unwrap();
        s.humans.truncate(2);
        s.assemblies.clear();
        let spot = WorldPos::new(30.0, 30.0, 0);
        for (i, h) in s.humans.iter_mut().enumerate() {
            h.pos = spot;
            h.band_id = i as u16;
        }
        s.humans[0].tissue_kg *= 0.68;
        s
    }

    fn gift(s: &mut Simulation, owner: usize, mat: u16) -> usize {
        let g = PartGeometry::from_box_and_edge(0.2, 0.1, 0.1, 0.5, 100.0, 0.9);
        let p = PhysicalPart::from_matter(
            PartId(s.next_part_id),
            archetype_sample(mat, 0.5, 293.0),
            0.0,
            g,
        );
        s.next_part_id += 1;
        s.spawn_assembly(p, s.humans[owner].pos, None, Some(s.humans[owner].id))
    }

    #[test]
    fn an_occupied_home_can_host_a_gathering_and_be_reused_after_vacancy() {
        let mut s = neighbors();
        let spot = s.humans[0].pos;
        let mut third = s.humans[1].clone();
        third.id = soc_core::AgentId(999);
        s.humans.push(third);
        for h in &mut s.humans {
            h.band_id = 0;
            h.intero.energy_deficit = 0.0;
            h.intero.threat_arousal = 0.0;
        }
        let dome = PartGeometry::shell(4.0, 3.0, 2.0, 0.1, 6.0, [0.0, 0.0, -1.0], 0.05, 80.0);
        let home = s.spawn_assembly(
            PhysicalPart::from_matter(PartId(911), archetype_sample(4, 80.0, 293.0), 0.0, dome),
            spot,
            None,
            None,
        );
        s.assemblies[home].cavity = soc_objects::evaluate_cavity(&s.assemblies[home], 293.0, 0.35);
        let home_id = s.assemblies[home].instance_id;
        for h in &mut s.humans {
            h.pos.x_m += 20.0;
        }
        census(&mut s, 1.0);
        gather_at_dusk(&mut s);
        assert_eq!(s.civic.bands[&0].gatherings, 0);
        for h in &mut s.humans {
            h.pos = spot;
        }
        census(&mut s, 1.0);
        assert_eq!(s.civic.reused_shelters, 0);
        assert_eq!(s.civic.bands[&0].tier, 1);
        gather_at_dusk(&mut s);
        assert_eq!(s.civic.bands[&0].gatherings, 1);
        assert!(s.humans[0].mind.peers.get(s.humans[2].id).is_some());
        for h in &mut s.humans {
            h.pos.x_m += 20.0;
        }
        census(&mut s, 7.0);
        assert_eq!(s.civic.dwellings[&home_id], None);
        s.humans[2].band_id = 4;
        s.humans[2].pos = spot;
        census(&mut s, 7.0);
        assert_eq!(s.civic.dwellings[&home_id], Some(4));
        assert_eq!(s.civic.reused_shelters, 1);
    }

    #[test]
    fn a_barter_swaps_both_goods_and_relief_costs_the_donor() {
        let mut s = neighbors();
        let table = MaterialTable::builtin().unwrap();
        let food = gift(&mut s, 1, 33);
        let good = gift(&mut s, 0, 4);
        let initial = (s.total_world_mass_kg(), s.total_world_energy_j(table));
        census(&mut s, 1.0);
        assert!(exchange(&mut s, 0, true, table));
        assert_eq!(s.assemblies[food].holder, Some(s.humans[0].id));
        assert_eq!(s.assemblies[good].holder, Some(s.humans[1].id));
        assert_eq!(s.civic.market_exchanges, 1);
        assert_eq!(s.civic.relations[&(0, 1)].exchanges, [1, 1]);
        let extra = gift(&mut s, 1, 33);
        let before = (s.total_world_mass_kg(), s.total_world_energy_j(table));
        assert!(before.0 > initial.0);
        assert!(exchange(&mut s, 1, false, table));
        assert_eq!(s.assemblies[extra].holder, Some(s.humans[0].id));
        assert_eq!(s.civic.bands[&1].relief, 1);
        assert_eq!(
            before,
            (s.total_world_mass_kg(), s.total_world_energy_j(table))
        );
        assert!(
            s.causal_log
                .iter()
                .any(|e| e.summary.contains("supplied food"))
        );
    }

    #[test]
    fn border_losses_produce_a_truce_and_subsequent_raids_stop() {
        let mut s = neighbors();
        let table = MaterialTable::builtin().unwrap();
        let p = s.region.patch_index_at_pos(30.0, 30.0) as u32;
        s.civic.territory.insert(p, 1);
        let food = gift(&mut s, 1, 33);
        for _ in 0..3 {
            assert!(exchange(&mut s, 0, true, table));
            s.set_holder(food, Some(s.humans[1].id));
        }
        assert_eq!(s.civic.relations[&(0, 1)].raids, 3);
        assert!(s.civic.truce(0, 1));
        assert!(!exchange(&mut s, 0, true, table));
        assert!(s.civic.bands[&0].unrest > 0.0);
        let unrest = s.civic.bands[&0].unrest;
        census(&mut s, 7.0);
        assert!(s.civic.bands[&0].unrest < unrest);
        assert_eq!(s.civic.relations[&(0, 1)].truce_days, 23.0);
    }

    #[test]
    fn reciprocal_agreements_link_bands_and_wealth_counts_the_propertyless() {
        let mut state = CivicState::default();
        for (a, b) in [(0, 1), (2, 1)] {
            for _ in 0..2 {
                state.trade(a, b, true);
                state.trade(b, a, true);
            }
        }
        assert_eq!(state.federations(), vec![vec![0, 1, 2]]);
        assert_eq!(gini(&mut [0.0, 0.0, 0.0, 4.0]), 0.75);
        assert_eq!(gini(&mut [1.0, 1.0, 1.0, 1.0]), 0.0);
        assert_eq!(tier(25, 12), 5);
        assert_eq!(tier(25, 0), 0);
    }
}
