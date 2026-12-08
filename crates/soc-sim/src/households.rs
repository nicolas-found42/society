//! Households follow recurring contact. Biological parents are retained when care changes hands.
use crate::{HumanAgent, HumanSex, Simulation};
use soc_core::AgentId;
use std::collections::BTreeMap;

#[derive(Default)]
struct BandCount {
    living: usize,
    women: usize,
    men: usize,
}

pub(crate) fn update(sim: &mut Simulation) {
    let mut counts = BTreeMap::<u16, BandCount>::new();
    let mut living = BTreeMap::<AgentId, usize>::new();
    for (i, h) in sim.humans.iter().enumerate().filter(|(_, h)| h.alive) {
        living.insert(h.id, i);
        let count = counts.entry(h.band_id).or_default();
        count.living += 1;
        if h.is_adult() && h.age_days < 45.0 * 365.0 {
            if h.sex == HumanSex::Female {
                count.women += 1;
            } else {
                count.men += 1;
            }
        }
    }
    for i in 0..sim.humans.len() {
        if !sim.humans[i].alive {
            continue;
        }
        let h = &sim.humans[i];
        let family_alive = |id: Option<AgentId>| id.is_some_and(|id| living.contains_key(&id));
        if !h.is_adult()
            && !family_alive(h.parent_a)
            && !family_alive(h.parent_b)
            && !family_alive(h.guardian)
        {
            let nearest = sim
                .humans
                .iter()
                .filter(|o| {
                    o.alive && o.is_adult() && h.band_id == o.band_id && h.pos.layer == o.pos.layer
                })
                .filter_map(|o| {
                    let d = h.pos.distance_2d_m(o.pos);
                    (d <= 30.0).then_some((d, o.id))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            if let Some((_, guardian)) = nearest {
                let id = h.id;
                sim.humans[i].guardian = Some(guardian);
                sim.humans[i].mind.peers.touch(guardian, 0.0, 0.5);
                sim.push_causal_event(
                    None,
                    Some(id),
                    None,
                    format!("Agent {} took in child {}", guardian.raw(), id.raw()),
                );
            }
        }
        let h = &sim.humans[i];
        let Some(group) = counts.get(&h.band_id) else {
            continue;
        };
        if group.living <= 3 && (group.women == 0 || group.men == 0) {
            // Join only a group actually met and remembered by this person.
            let host = h
                .mind
                .peers
                .traces
                .iter()
                .filter_map(|t| {
                    let peer = &sim.humans[*living.get(&t.peer_id)?];
                    (peer.band_id != h.band_id
                        && counts.get(&peer.band_id)?.living >= 6
                        && t.familiarity_0_1 > 0.15
                        && peer.pos.layer == h.pos.layer
                        && peer.pos.distance_2d_m(h.pos) < 15.0)
                        .then_some((peer.band_id, peer.id))
                })
                .min();
            if let Some((band, _)) = host {
                let (id, previous) = (h.id, h.band_id);
                sim.humans[i].band_id = band;
                sim.push_causal_event(
                    None,
                    Some(id),
                    None,
                    format!(
                        "Agent {} from band {} settled with band {}",
                        id.raw(),
                        previous,
                        band
                    ),
                );
            }
        }
        let h = &sim.humans[i];
        if !h.is_adult() || family_alive(h.bond) {
            continue;
        }
        let candidate = h
            .mind
            .peers
            .traces
            .iter()
            .filter(|t| t.familiarity_0_1 > 0.60 && t.kinship_0_1 < 0.25)
            .filter_map(|t| {
                let &j = living.get(&t.peer_id)?;
                let other = &sim.humans[j];
                (j != i
                    && other.is_adult()
                    && !family_alive(other.bond)
                    && other.pos.layer == h.pos.layer
                    && other.pos.distance_2d_m(h.pos) < 5.0
                    && other
                        .mind
                        .peers
                        .get(h.id)
                        .is_some_and(|r| r.familiarity_0_1 > 0.60 && r.kinship_0_1 < 0.25))
                .then_some((j, t.familiarity_0_1))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)));
        if let Some((j, _)) = candidate {
            let (a, b) = (h.id, sim.humans[j].id);
            sim.humans[i].bond = Some(b);
            sim.humans[j].bond = Some(a);
            sim.push_causal_event(
                None,
                Some(a),
                None,
                format!("Agents {} and {} formed a household", a.raw(), b.raw()),
            );
        }
    }
}

pub(crate) fn preferred_peer(h: &HumanAgent, id: AgentId) -> bool {
    h.guardian == Some(id)
        || h.bond == Some(id)
        || (!h.is_adult() && (h.parent_a == Some(id) || h.parent_b == Some(id)))
}

/// A witness already at the body can set down a carried stone to mark the resting place.
pub(crate) fn mark_resting_place(
    sim: &mut Simulation,
    lost: AgentId,
    pos: soc_core::WorldPos,
    table: &soc_matter::MaterialTable,
) {
    let marker = sim
        .humans
        .iter()
        .enumerate()
        .filter(|(_, h)| {
            h.alive
                && h.pos.layer == pos.layer
                && h.pos.distance_2d_m(pos) <= crate::engine::REACH_M
        })
        .filter(|(_, h)| {
            h.mind
                .peers
                .get(lost)
                .is_some_and(|t| t.familiarity_0_1 > 0.3 || t.kinship_0_1 > 0.2)
        })
        .find_map(|(i, h)| {
            let a = sim.held_indices(h.id).into_iter().find(|&ai| {
                let a = &sim.assemblies[ai];
                a.parts.len() == 1
                    && a.total_mass_kg() >= 0.25
                    && a.parts[0].props().hardness_mohs >= 3.0
            })?;
            Some((i, a))
        });
    if let Some((i, ai)) = marker {
        let need = sim.assemblies[ai].total_mass_kg() * 9.81 * 0.2;
        if crate::operators::exert_into_patch(sim, i, need, table) >= 0.99 * need {
            sim.set_holder(ai, None);
            sim.move_assembly(ai, pos);
            sim.push_causal_event(
                None,
                Some(lost),
                Some(sim.assemblies[ai].instance_id),
                format!(
                    "Agent {} placed a stone at the resting place of {}",
                    sim.humans[i].id.raw(),
                    lost.raw()
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soc_core::{ScenarioConfig, SeedSpec, WorldPos};

    #[test]
    fn a_displaced_person_joins_a_familiar_host_and_a_witness_sets_down_a_real_marker() {
        let mut s = Simulation::new(ScenarioConfig {
            seed: SeedSpec::Fixed(9),
            fine_grid_size: 16,
            ..Default::default()
        })
        .unwrap();
        let pos = WorldPos::new(30.0, 30.0, 0);
        for h in &mut s.humans {
            h.pos = pos;
        }
        s.humans[0].band_id = 8;
        let host = s.humans[1].id;
        let migrant = s.humans[0].id;
        s.humans[0].mind.peers.touch(host, 0.0, 0.8);
        s.humans[0].pos.x_m += 80.0;
        update(&mut s);
        assert_eq!(s.humans[0].band_id, 8);
        s.humans[0].pos = pos;
        update(&mut s);
        assert_eq!(s.humans[0].band_id, s.humans[1].band_id);
        let stone = soc_objects::PhysicalPart::from_matter(
            soc_core::PartId(999),
            soc_matter::archetype_sample(4, 1.0, 293.0),
            0.0,
            soc_objects::PartGeometry::from_box_and_edge(0.2, 0.1, 0.1, 1.0, 100.0, 0.9),
        );
        let i = s.spawn_assembly(stone, pos, None, Some(migrant));
        s.humans[1].alive = false;
        let table = soc_matter::MaterialTable::builtin().unwrap();
        mark_resting_place(&mut s, host, pos, table);
        assert_eq!(s.assemblies[i].holder, None);
        assert!(
            s.causal_log
                .iter()
                .any(|e| e.subject_assembly == Some(s.assemblies[i].instance_id)
                    && e.summary.contains("resting place"))
        );
    }

    #[test]
    fn repeated_contact_forms_reciprocal_bonds_and_an_orphan_keeps_their_ancestry() {
        let mut s = Simulation::new(ScenarioConfig {
            seed: SeedSpec::Fixed(9),
            fine_grid_size: 16,
            ..Default::default()
        })
        .unwrap();
        let ids = [s.humans[0].id, s.humans[1].id, s.humans[2].id];
        for h in &mut s.humans {
            h.pos = WorldPos::new(30.0, 30.0, 0);
        }
        s.humans[0].mind.peers.touch(ids[1], 0.0, 0.8);
        s.humans[1].mind.peers.touch(ids[0], 0.0, 0.8);
        s.humans[2].age_days = 30.0;
        let dead_parent = Some(AgentId::new(999));
        s.humans[2].parent_a = dead_parent;
        update(&mut s);
        assert_eq!(s.humans[0].bond, Some(ids[1]));
        assert_eq!(s.humans[1].bond, Some(ids[0]));
        assert_eq!(s.humans[2].guardian, Some(ids[0]));
        assert_eq!(s.humans[2].parent_a, dead_parent);
        let before = s.causal_log.len();
        update(&mut s);
        assert_eq!(s.causal_log.len(), before);
    }
}
