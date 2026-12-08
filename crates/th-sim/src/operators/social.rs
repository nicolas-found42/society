use crate::engine::Simulation;
use crate::operators::OperatorContext;
use crate::telemetry::FlightEvent;
use th_mind::{ActionOp, ObsVec, OutcomeVec};
use th_objects::{MarkKind, PhysicalMark};

pub fn execute(
    sim: &mut Simulation,
    op: ActionOp,
    ctx: OperatorContext,
    obs_a: &ObsVec,
    outcome: &mut OutcomeVec,
) {
    let idx = ctx.idx;
    let agent_id = ctx.agent_id;
    let agent_pos = ctx.agent_pos;

    match op {
        ActionOp::MarkRecord => {
            if let Some(ai) = ctx.nearby_asm_idx {
                let best_rule = sim.humans[idx]
                    .mind
                    .rule_bank
                    .rules
                    .iter_mut()
                    .filter(|r| r.occupied && r.samples >= 2 && !r.recorded_externally)
                    .max_by_key(|r| r.samples);
                if let Some(r) = best_rule {
                    r.recorded_externally = true;
                    let payload = bincode::serialize(r).unwrap_or_default();
                    sim.assemblies[ai].marks.push(PhysicalMark {
                        kind: MarkKind::Incised,
                        author_id: agent_id,
                        created_tick: sim.time.tick,
                        durability: 0.95,
                        payload,
                    });
                    outcome.signal_gain = 0.6;
                }
            }
        }
        ActionOp::ReadRecord => {
            if let Some(mark) = sim
                .assemblies
                .iter()
                .filter(|a| a.pos.distance_2d_m(agent_pos) < 40.0)
                .flat_map(|a| a.marks.iter())
                .next()
                .cloned()
                && let Ok(rule) = bincode::deserialize::<th_mind::CausalRule>(&mark.payload)
            {
                let senses = sim.humans[idx].mind.senses;
                sim.humans[idx]
                    .mind
                    .rule_bank
                    .copy_rule_masked(rule, sim.time.tick as u32, &senses);
                if sim.humans.iter().any(|h| h.id == mark.author_id && !h.alive) {
                    sim.capabilities.first_recorded_rule_outlived_author = true;
                }
            }
        }
        ActionOp::ShareFood => {
            if sim.humans[idx].carried_food_kg > 1.0 {
                let recipient = sim
                    .humans
                    .iter()
                    .enumerate()
                    .find(|(j, o)| {
                        *j != idx
                            && o.alive
                            && o.energy_kcal < 14_000.0
                            && o.pos.distance_2d_m(agent_pos) < 40.0
                    })
                    .map(|(j, o)| (j, o.id));
                if let Some((j, oid)) = recipient {
                    let gift = 0.6f32;
                    let bi = sim.humans[idx].carried_food_kg;
                    let bj = sim.humans[j].carried_food_kg;
                    sim.humans[idx].carried_food_kg -= gift;
                    sim.humans[j].carried_food_kg += gift;
                    let delta = (f64::from(sim.humans[idx].carried_food_kg) - f64::from(bi))
                        + (f64::from(sim.humans[j].carried_food_kg) - f64::from(bj));
                    sim.boundary_mass_delta_kg += delta;
                    sim.humans[idx]
                        .mind
                        .social
                        .upsert(oid, 0.0, 0.12, 0.5, 0.0, sim.time.tick);
                    sim.humans[j]
                        .mind
                        .social
                        .upsert(agent_id, 0.0, 0.18, -0.5, 0.0, sim.time.tick);
                }
            }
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
                || sim.humans[idx].rng.next_f32()
                    < 0.25 * sim.config.constants.lexicon_coin_rate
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
                let tok_str = String::from_utf8_lossy(&tok)
                    .trim_end_matches('\0')
                    .to_string();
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
                if j == idx || !sim.humans[j].alive {
                    continue;
                }
                if sim.humans[j].pos.distance_2d_m(agent_pos) < 40.0 {
                    if let Some(r) = best_rule {
                        let learner_senses = sim.humans[j].mind.senses;
                        sim.humans[j].mind.rule_bank.copy_rule_masked(
                            r,
                            sim.time.tick as u32,
                            &learner_senses,
                        );
                    }
                    if let Some(w) = word_to_share
                        && sim.humans[j].mind.lexicon.hear_word(&w)
                        && let Some(own) = sim.humans[idx]
                            .mind
                            .lexicon
                            .entries
                            .iter_mut()
                            .find(|e| e.token == w.token)
                    {
                        own.shared_agreement = (own.shared_agreement + 0.18).min(1.0);
                    }
                }
            }
        }
        _ => {}
    }
}
