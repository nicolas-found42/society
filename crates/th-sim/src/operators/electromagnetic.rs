use crate::engine::Simulation;
use crate::operators::OperatorContext;
use th_materials::{MaterialTable, battery_voltage_v, is_diode_junction};
use th_mind::{ActionOp, ObsVec, OutcomeVec};
use th_objects::{BehaviorCache, BehaviorCacheKind};

pub fn execute(
    sim: &mut Simulation,
    op: ActionOp,
    ctx: OperatorContext,
    table: &MaterialTable,
    outcome: &mut OutcomeVec,
) {
    let idx = ctx.idx;
    let agent_id = ctx.agent_id;
    let agent_pos = ctx.agent_pos;

    match op {
        ActionOp::Conduct | ActionOp::Induce | ActionOp::Store => {
            let v = battery_voltage_v(
                &table.get(94).props,
                &table.get(81).props,
                &table.get(121).props,
            );
            let stack_mult =
                (1.0 + (sim.humans[idx].mind.rule_bank.active_count() as f32 * 0.15)).min(12.0);
            let total_v = v * stack_mult;
            let current_a = (total_v * 0.8).clamp(0.1, 25.0);
            if total_v > sim.capabilities.max_controlled_voltage_v {
                sim.capabilities.max_controlled_voltage_v = total_v;
                sim.capabilities.max_controlled_current_a =
                    sim.capabilities.max_controlled_current_a.max(current_a);
                if sim.capabilities.first_voltage_day.is_none() {
                    sim.record_physical_first(
                        "First controlled electrical voltage & current",
                        Some(agent_id),
                        |c, d| c.first_voltage_day = Some(d),
                    );
                }
            }
            let wt = sim.config.constants.hidden_sense_wake_threshold;
            sim.humans[idx]
                .mind
                .senses
                .try_wake_hidden(ObsVec::ELECTRICAL, 0.8, wt);
            if total_v >= 4.2
                && sim.humans[idx]
                    .mind
                    .senses
                    .try_wake_hidden(ObsVec::BANDGAP, 0.6, wt)
            {
                sim.humans[idx].mind.recently_woken_channel = Some(ObsVec::BANDGAP as u8);
            }
            sim.humans[idx]
                .mind
                .senses
                .improve_precision(ObsVec::ELECTRICAL, 0.05);
            outcome.voltage_gain_v = total_v;
        }
        ActionOp::Switch => {
            let i_si = &table.get(183).props;
            if sim.capabilities.max_controlled_voltage_v >= 1.0
                && is_diode_junction(i_si, -0.35, i_si, 0.35)
            {
                let freq_hz = (1000.0
                    * (1.0
                        + f64::from(sim.humans[idx].mind.senses.precision[ObsVec::BANDGAP])
                            * 100.0))
                    .min(1e9);
                if freq_hz > sim.capabilities.max_switching_freq_hz {
                    sim.capabilities.max_switching_freq_hz = freq_hz;
                    if sim.capabilities.first_switching_day.is_none() {
                        sim.record_physical_first(
                            "First voltage-controlled switching assembly (LookupTable cached)",
                            Some(agent_id),
                            |c, d| c.first_switching_day = Some(d),
                        );
                    }
                }
                if let Some(ai) = ctx.nearby_asm_idx
                    && sim.assemblies[ai].cache.is_none()
                {
                    let mut lut = [0u8; 16];
                    for (i, slot) in lut.iter_mut().enumerate() {
                        *slot = ((!(i as u8)) & 0x0F) ^ 0x05;
                    }
                    let p0 = &sim.assemblies[ai].parts[0];
                    let n_parts = sim.assemblies[ai].parts.len() as u16;
                    sim.assemblies[ai].cache = Some(BehaviorCache::new(
                        format!(
                            "voltage-controlled switch {}",
                            sim.assemblies[ai].instance_id.raw()
                        ),
                        BehaviorCacheKind::LookupTable {
                            table: lut,
                            switching_freq_hz: freq_hz,
                        },
                        p0.temp_k,
                        p0.fatigue_damage,
                        n_parts,
                    ));
                }
                outcome.signal_gain = 1.0;
            }
        }
        ActionOp::Radiate if sim.capabilities.max_switching_freq_hz > 0.0 => {
            let range_m = (500.0
                + sim.capabilities.max_switching_freq_hz.sqrt() as f32 * 50.0)
                .min(50_000.0);
            let bitrate_bps = (sim.capabilities.max_switching_freq_hz * 0.25).max(100.0);
            let photon_ev = 1.42f32;
            sim.capabilities.max_signal_range_m =
                sim.capabilities.max_signal_range_m.max(range_m);
            sim.capabilities.max_channel_bitrate_bps =
                sim.capabilities.max_channel_bitrate_bps.max(bitrate_bps);
            sim.capabilities.max_controlled_photon_ev =
                sim.capabilities.max_controlled_photon_ev.max(photon_ev);
            if sim.capabilities.first_signal_link_day.is_none() {
                sim.record_physical_first(
                    "First long-distance decoded signal channel (ChannelModel cached)",
                    Some(agent_id),
                    |c, d| c.first_signal_link_day = Some(d),
                );
            }
            if let Some(ai) = ctx.nearby_asm_idx {
                let p0 = &sim.assemblies[ai].parts[0];
                let n_parts = sim.assemblies[ai].parts.len() as u16;
                sim.assemblies[ai].cache = Some(BehaviorCache::new(
                    format!("signal channel {}", sim.assemblies[ai].instance_id.raw()),
                    BehaviorCacheKind::ChannelModel {
                        signal_strength_db: -42.0,
                        noise_floor_db: -95.0,
                        delay_s: range_m / 2.99e8,
                        throughput_bps: bitrate_bps,
                        range_m,
                    },
                    p0.temp_k,
                    p0.fatigue_damage,
                    n_parts,
                ));
            }
            for s in &mut sim.settlements {
                if s.pos.distance_2d_m(agent_pos) <= f64::from(range_m) {
                    s.symbols_received = s.symbols_received.saturating_add(16);
                    s.signal_range_m = s.signal_range_m.max(range_m);
                    s.signal_bitrate_bps = s.signal_bitrate_bps.max(bitrate_bps);
                }
            }
            outcome.signal_gain = 1.5;
        }
        _ => {}
    }
}
