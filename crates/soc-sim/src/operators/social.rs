//! Social operators: incising records, reading them, handing food over, and teaching by voice.

use crate::engine::{REACH_M, Simulation, edible_energy_j};
use crate::operators::{OperatorContext, can_carry, dump_slice, exert_into_part, held_by_mass, patch_index};
use crate::telemetry::FlightEvent;
use soc_matter::MaterialTable;
use soc_mind::{ActionOp, ObsVec, OutcomeVec};
use soc_objects::{MarkKind, PhysicalMark};

/// How far a spoken lesson carries (m).
const VOICE_M: f64 = 10.0;
/// How close one must be to make out marks on an object (m).
const READ_M: f64 = 3.0;

pub fn execute(sim: &mut Simulation, op: ActionOp, ctx: OperatorContext, obs_a: &ObsVec, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let agent_id = sim.humans[idx].id;
    let agent_pos = sim.humans[idx].pos;

    match op {
        ActionOp::MarkRecord => {
            let held = held_by_mass(sim, idx);
            // Incise the lightest held object, or the nearest loose one, with another held object
            // at least nearly as hard (soft surfaces such as clay, wood or bone take a fingernail).
            let surface = held.last().copied().or_else(|| sim.nearest_loose(agent_pos, REACH_M, |a| !a.is_burning()));
            let Some(ai) = surface else { return };
            let s_hard = sim.assemblies[ai].parts[0].effective_props(table).hardness_mohs;
            let stylus_ok = s_hard < 2.0
                || held
                    .iter()
                    .any(|&h| h != ai && sim.assemblies[h].parts[0].effective_props(table).hardness_mohs >= s_hard * 0.8);
            if !stylus_ok {
                return;
            }
            let best_rule = sim.humans[idx]
                .mind
                .rule_bank
                .rules
                .iter_mut()
                .filter(|r| r.occupied && r.samples >= 2 && !r.recorded_externally)
                .max_by_key(|r| r.samples);
            let Some(r) = best_rule else { return };
            r.recorded_externally = true;
            let payload = bincode::serialize(r).unwrap_or_default();
            exert_into_part(sim, idx, ai, 0, 300.0 * ctx.effort(), ctx.busy_s(), table);
            let dust = {
                sim.check_for_pruning(ai);
                let p = &mut sim.assemblies[ai].parts[0];
                let frac = (0.0005 / p.total_kg().max(1e-9)).min(0.05);
                p.take_fraction(frac)
            };
            let pi = patch_index(sim, agent_pos);
            dump_slice(sim, pi, &dust);
            sim.assemblies[ai].marks.push(PhysicalMark {
                kind: MarkKind::Incised,
                author_id: agent_id,
                created_tick: sim.time.tick,
                durability: (s_hard / 7.0).clamp(0.2, 0.99),
                payload,
            });
            outcome.signal_gain = 0.6;
        }
        ActionOp::ReadRecord => {
            let mark = sim
                .assemblies
                .iter()
                .filter(|a| a.pos.distance_2d_m(agent_pos) <= READ_M)
                .flat_map(|a| a.marks.iter())
                .find_map(|m| bincode::deserialize::<soc_mind::CausalRule>(&m.payload).ok().map(|r| (m.author_id, r)));
            if let Some((author, rule)) = mark {
                let senses = sim.humans[idx].mind.senses;
                sim.humans[idx].mind.rule_bank.copy_rule_masked(rule, sim.time.tick as u32, &senses);
                if author != agent_id && sim.humans.iter().any(|h| h.id == author && !h.alive) {
                    sim.capabilities.first_recorded_rule_outlived_author = true;
                }
                outcome.signal_gain = 0.4;
            }
        }
        ActionOp::ShareFood => {
            let held = held_by_mass(sim, idx);
            let Some(food) = held.iter().copied().find(|&a| sim.assemblies[a].parts.iter().any(|p| edible_energy_j(p, table) > 0.0)) else {
                return;
            };
            // Hand it to the thinnest person within reach who is thinner than the giver.
            let mine = sim.humans[idx].tissue_ratio();
            let kg = sim.assemblies[food].total_mass_kg();
            let recipient = sim
                .humans
                .iter()
                .enumerate()
                .filter(|(j, o)| *j != idx && o.alive && o.pos.distance_2d_m(agent_pos) <= REACH_M * 2.0 && o.tissue_ratio() < mine)
                .min_by(|(_, a), (_, b)| a.tissue_ratio().total_cmp(&b.tissue_ratio()).then(a.id.raw().cmp(&b.id.raw())))
                .map(|(j, o)| (j, o.id, o.pos));
            let Some((j, oid, opos)) = recipient else { return };
            if !can_carry(sim, j, kg) {
                return;
            }
            sim.set_holder(food, Some(oid));
            sim.move_assembly(food, opos);
            let tick = sim.time.tick;
            sim.humans[idx].mind.social.upsert(oid, 0.0, 0.12, 0.5, 0.0, tick);
            sim.humans[j].mind.social.upsert(agent_id, 0.0, 0.18, -0.5, 0.0, tick);
        }
        ActionOp::TeachNearby => {
            let best_rule = sim.humans[idx]
                .mind
                .rule_bank
                .rules
                .iter()
                .filter(|r| r.occupied && r.samples >= 2)
                .max_by_key(|r| r.samples)
                .copied();

            let word_to_share = if sim.humans[idx].mind.lexicon.entries.is_empty()
                || sim.humans[idx].rng.next_f32() < 0.25 * sim.config.constants.lexicon_coin_rate
            {
                let agent = &mut sim.humans[idx];
                let tok = agent.mind.lexicon.coin_word(
                    obs_a,
                    [0.15, 0.5, 10.0, 0.0, 0.0],
                    [
                        outcome.sharpness_gain,
                        outcome.heat_gain_k / 500.0,
                        0.0,
                        outcome.voltage_gain_v,
                        0.0,
                        outcome.food_or_water_gain,
                    ],
                    &mut agent.rng,
                );
                let tok_str = String::from_utf8_lossy(&tok).trim_end_matches('\0').to_string();
                sim.flight_recorder.push(FlightEvent::WordCoinage {
                    tick: sim.time.tick,
                    agent_id,
                    token: tok_str,
                });
                sim.humans[idx].mind.lexicon.entries.last().copied()
            } else {
                let len = sim.humans[idx].mind.lexicon.entries.len();
                let pick = sim.humans[idx].rng.next_usize(len);
                Some(sim.humans[idx].mind.lexicon.entries[pick])
            };

            for j in 0..sim.humans.len() {
                if j == idx || !sim.humans[j].alive || sim.humans[j].pos.distance_2d_m(agent_pos) > VOICE_M {
                    continue;
                }
                if let Some(r) = best_rule {
                    let learner_senses = sim.humans[j].mind.senses;
                    sim.humans[j].mind.rule_bank.copy_rule_masked(r, sim.time.tick as u32, &learner_senses);
                }
                if let Some(w) = word_to_share
                    && sim.humans[j].mind.lexicon.hear_word(&w)
                    && let Some(own) = sim.humans[idx].mind.lexicon.entries.iter_mut().find(|e| e.token == w.token)
                {
                    own.shared_agreement = (own.shared_agreement + 0.18).min(1.0);
                }
            }
        }
        _ => {}
    }
}
