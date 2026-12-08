//! Electromagnetic operators. Everything here needs real parts in hand: two different metals in
//! an electrolyte make a cell whose energy comes from corroding the more reactive metal; a
//! magnet moved past a conductor induces a voltage from muscle work; a junction of differently
//! doped semiconductor switches; a switched conductor radiates.

use crate::engine::Simulation;
use crate::operators::{heat_part_over, OperatorContext, exert, held_by_mass, patch_index};
use th_materials::{MaterialProps, MaterialTable, battery_voltage_v, chem, is_diode_junction};
use th_mind::{ActionOp, ObsVec, OutcomeVec};
use th_objects::{BehaviorCache, BehaviorCacheKind};

/// Internal resistance of a hand-held cell (ohm).
const CELL_OHM: f64 = 5.0;

pub fn execute(sim: &mut Simulation, op: ActionOp, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    match op {
        ActionOp::Conduct => conduct(sim, ctx, table, outcome),
        ActionOp::Induce => induce(sim, ctx, table, outcome),
        ActionOp::Store => {
            let idx = ctx.idx;
            let held = held_by_mass(sim, idx);
            let Some(cell) = held_cell(sim, &held, table) else { return };
            // A conductor-insulator-conductor stack charges to the cell voltage (its stored
            // energy is nanojoules and is not tracked).
            let stack = held.iter().any(|&a| {
                let ps: Vec<f32> = sim.assemblies[a].parts.iter().map(|p| p.effective_props(table).log10_elec_cond_s_m).collect();
                ps.windows(3).any(|w| w[0] >= 5.0 && w[1] <= -6.0 && w[2] >= 5.0)
            });
            if stack {
                outcome.voltage_gain_v = cell.v * 0.5;
                wake(sim, idx, ObsVec::ELECTRICAL, (cell.v / 2.0).min(1.0));
            }
        }
        ActionOp::Switch => switch(sim, ctx, table, outcome),
        ActionOp::Radiate => radiate(sim, ctx, table, outcome),
        _ => {}
    }
}

fn wake(sim: &mut Simulation, idx: usize, channel: usize, strength: f32) {
    let wt = sim.config.constants.hidden_sense_wake_threshold;
    let m = &mut sim.humans[idx].mind;
    if m.senses.try_wake_hidden(channel, strength, wt) {
        m.recently_woken_channel = Some(channel as u8);
    }
    m.senses.improve_precision(channel, 0.02 * strength);
}

/// A galvanic cell formed by what is held: the reactive metal (anode), the noble one (cathode)
/// and the electrolyte they are dipped in.
#[derive(Clone, Copy)]
struct Cell {
    anode: (usize, usize, usize),
    cathode: (usize, usize),
    v: f32,
}

fn soluble(p: &MaterialProps) -> bool {
    p.hardness_mohs > 0.0 && p.hardness_mohs <= 3.0 && p.combustion_mj_kg <= 0.0 && !chem::is_metallic(p) && p.brittleness_0_1 >= 0.4
}

/// Electrolyte held in a vessel: an ionic fluid component, or water with salts dissolved in it.
fn electrolyte(sim: &Simulation, held: &[usize], table: &MaterialTable) -> Option<(usize, MaterialProps)> {
    for &a in held {
        for p in &sim.assemblies[a].parts {
            let liquid = p.free_liquid_kg();
            for s in 0..4 {
                let id = p.mix.mat_ids[s];
                if id == 0 || p.comp_kg[s] <= 1e-4 {
                    continue;
                }
                let props = table.get(id).props;
                if props.hardness_mohs == 0.0 && props.log10_elec_cond_s_m > -1.0 {
                    return Some((a, props));
                }
            }
            if liquid > 0.01 {
                let dissolved: f64 = (0..4)
                    .filter(|&s| p.mix.mat_ids[s] != 0 && soluble(&table.get(p.mix.mat_ids[s]).props))
                    .map(|s| p.comp_kg[s])
                    .sum();
                let ratio = dissolved / liquid;
                if ratio >= 0.005 {
                    let mut brine = table.get(chem::pool::WATER).props;
                    brine.log10_elec_cond_s_m = -5.3 + 6.0 * (ratio * 20.0).min(1.0) as f32;
                    if brine.log10_elec_cond_s_m > -1.0 {
                        return Some((a, brine));
                    }
                }
            }
        }
    }
    None
}

fn held_cell(sim: &Simulation, held: &[usize], table: &MaterialTable) -> Option<Cell> {
    let (ea, elec) = electrolyte(sim, held, table)?;
    let mut metals: Vec<(usize, usize, usize, f32)> = Vec::new();
    for &a in held {
        if a == ea {
            continue;
        }
        for (k, p) in sim.assemblies[a].parts.iter().enumerate() {
            for s in 0..4 {
                let id = p.mix.mat_ids[s];
                if id != 0 && p.comp_kg[s] > 1e-3 && chem::is_metallic(&table.get(id).props) {
                    metals.push((a, k, s, table.get(id).props.rx_polarity));
                }
            }
        }
    }
    let anode = *metals.iter().min_by(|x, y| x.3.total_cmp(&y.3))?;
    let cathode = *metals.iter().filter(|m| m.0 != anode.0).max_by(|x, y| x.3.total_cmp(&y.3))?;
    if cathode.3 - anode.3 < 0.05 {
        return None;
    }
    let pa = &sim.assemblies[anode.0].parts[anode.1];
    let pc = &sim.assemblies[cathode.0].parts[cathode.1];
    let v = battery_voltage_v(&table.get(pa.mix.mat_ids[anode.2]).props, &table.get(pc.mix.mat_ids[cathode.2]).props, &elec);
    (v > 0.0).then_some(Cell {
        anode: (anode.0, anode.1, anode.2),
        cathode: (cathode.0, cathode.1),
        v,
    })
}

pub(crate) fn touching_cell_voltage(sim: &Simulation, held: &[usize], table: &MaterialTable) -> f32 {
    held_cell(sim, held, table).map_or(0.0, |cell| cell.v)
}

fn record_voltage(sim: &mut Simulation, agent: th_core::AgentId, v: f32, amps: f32) {
    let c = &mut sim.capabilities;
    c.max_controlled_voltage_v = c.max_controlled_voltage_v.max(v);
    c.max_controlled_current_a = c.max_controlled_current_a.max(amps);
    if v >= 0.5 && sim.capabilities.first_voltage_day.is_none() {
        sim.record_physical_first("First controlled electrical voltage & current", Some(agent), |c, d| {
            c.first_voltage_day = Some(d);
        });
    }
}

fn conduct(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let agent = sim.humans[idx].id;
    let held = held_by_mass(sim, idx);
    let Some(cell) = held_cell(sim, &held, table) else { return };
    let (aa, ak, aslot) = cell.anode;
    let mat = sim.assemblies[aa].parts[ak].mix.mat_ids[aslot];
    let Some(per_kg) = chem::corrode(table, mat, 1.0) else { return };
    if per_kg.heat_j <= 0.0 {
        return;
    }
    // Closing the circuit through the body and a wet hand: current set by the cell.
    let amps = f64::from(cell.v) / CELL_OHM;
    let want_j = f64::from(cell.v) * amps * ctx.busy_s();
    let pi = patch_index(sim, sim.humans[idx].pos);
    let avail = sim.assemblies[aa].parts[ak].comp_kg[aslot] * 0.5;
    let o2_cap = sim.region.patches[pi].air.o2_kg * 0.1 / 0.3;
    let kg = (want_j / per_kg.heat_j).min(avail).min(o2_cap);
    let Some(c) = chem::corrode(table, mat, kg) else { return };
    if c.input_kg <= 0.0 || !sim.assemblies[aa].parts[ak].transmute(aslot, c.input_kg, c.to, c.product_kg) {
        return;
    }
    {
        let patch = &mut sim.region.patches[pi];
        patch.air.o2_kg -= c.o2_kg;
        patch.sync();
    }
    sim.book(vec![(c.from, -c.input_kg), (chem::pool::OXYGEN, -c.o2_kg), (c.to, c.product_kg)]);
    // The electrical work ends as Joule heat in the circuit.
    let (ca, ck) = cell.cathode;
    sim.assemblies[ca].parts[ck].add_heat(c.heat_j);
    let delivered_a = (c.heat_j / (CELL_OHM * ctx.busy_s())).sqrt() as f32;
    record_voltage(sim, agent, cell.v, delivered_a);
    sim.capabilities.max_delta_rx_harnessed = sim.capabilities.max_delta_rx_harnessed.max(cell.v / 2.2);
    wake(sim, idx, ObsVec::ELECTRICAL, (cell.v / 2.0).min(1.0));
    outcome.voltage_gain_v = cell.v;
    if cell.v > 40.0 {
        outcome.pain_incurred = 1.0;
    }
}

fn induce(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let agent = sim.humans[idx].id;
    let held = held_by_mass(sim, idx);
    let magnet = held.iter().copied().find(|&a| sim.assemblies[a].parts[0].effective_props(table).magnetic_index_0_9 >= 2.0);
    let Some(m) = magnet else { return };
    let conductor = held.iter().copied().filter(|&a| a != m).find(|&a| {
        let p = &sim.assemblies[a].parts[0];
        p.effective_props(table).log10_elec_cond_s_m >= 5.0 && p.geom.length_m >= 0.3
    });
    let Some(c) = conductor else { return };
    // Moving the magnet past the conductor: the muscle work becomes current, then heat.
    let w = exert(sim, idx, 50.0 * ctx.busy_s() * ctx.effort(), table);
    if w <= 0.0 {
        return;
    }
    let mag = sim.assemblies[m].parts[0].effective_props(table).magnetic_index_0_9;
    let len = sim.assemblies[c].parts[0].geom.length_m;
    let v = 0.02 * mag * len * ctx.effort() as f32 * (sim.assemblies[c].parts.len() as f32).sqrt();
    heat_part_over(sim, c, 0, 0.5 * w, ctx.busy_s());
    heat_part_over(sim, m, 0, 0.5 * w, ctx.busy_s());
    let amps = (0.5 * w / ctx.busy_s() / f64::from(v.max(1e-3))) as f32;
    record_voltage(sim, agent, v, amps.min(100.0));
    wake(sim, idx, ObsVec::MAGNETIC, (mag / 9.0).min(1.0));
    wake(sim, idx, ObsVec::ELECTRICAL, (v * 5.0).min(1.0));
    outcome.voltage_gain_v = v;
}

fn switch(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let agent = sim.humans[idx].id;
    let held = held_by_mass(sim, idx);
    let Some(cell) = held_cell(sim, &held, table) else { return };
    // A held assembly with two touching parts that form a junction.
    let junction = held.iter().copied().find_map(|a| {
        let asm = &sim.assemblies[a];
        asm.joints.iter().find_map(|j| {
            let (pa, pb) = (&asm.parts[j.part_a_idx as usize], &asm.parts[j.part_b_idx as usize]);
            is_diode_junction(&pa.effective_props(table), pa.dopant_rx, &pb.effective_props(table), pb.dopant_rx)
                .then(|| (a, pa.geom.thickness_m.min(pb.geom.thickness_m)))
        })
    });
    let Some((ja, thick)) = junction else { return };
    let freq_hz = (10.0 / f64::from(thick.max(1e-6))).min(1e9) * f64::from(cell.v.min(5.0)) / 5.0;
    if freq_hz > sim.capabilities.max_switching_freq_hz {
        sim.capabilities.max_switching_freq_hz = freq_hz;
    }
    if sim.capabilities.first_switching_day.is_none() {
        sim.record_physical_first("First voltage-controlled switching assembly (LookupTable cached)", Some(agent), |c, d| {
            c.first_switching_day = Some(d);
        });
    }
    if sim.assemblies[ja].cache.is_none() {
        let mut lut = [0u8; 16];
        for (i, slot) in lut.iter_mut().enumerate() {
            *slot = ((!(i as u8)) & 0x0F) ^ 0x05;
        }
        let p0 = &sim.assemblies[ja].parts[0];
        let n_parts = sim.assemblies[ja].parts.len() as u16;
        let tag = format!("voltage-controlled switch {}", sim.assemblies[ja].instance_id.raw());
        sim.assemblies[ja].cache = Some(BehaviorCache::new(
            tag,
            BehaviorCacheKind::LookupTable {
                table: lut,
                switching_freq_hz: freq_hz,
            },
            p0.temp_k,
            p0.fatigue_damage,
            n_parts,
        ));
    }
    wake(sim, idx, ObsVec::BANDGAP, 0.6);
    outcome.signal_gain = 1.0;
}

fn radiate(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let agent = sim.humans[idx].id;
    let pos = sim.humans[idx].pos;
    let held = held_by_mass(sim, idx);
    let Some(cell) = held_cell(sim, &held, table) else { return };
    let switch_freq = held.iter().find_map(|&a| match &sim.assemblies[a].cache {
        Some(c) => match c.kind {
            BehaviorCacheKind::LookupTable { switching_freq_hz, .. } => Some(switching_freq_hz),
            _ => None,
        },
        None => None,
    });
    let Some(freq) = switch_freq else { return };
    let antenna = held.iter().copied().find(|&a| {
        let p = &sim.assemblies[a].parts[0];
        p.effective_props(table).log10_elec_cond_s_m >= 5.0 && p.geom.length_m >= 0.5
    });
    let Some(ant) = antenna else { return };
    let len = sim.assemblies[ant].parts[0].geom.length_m;
    let range_m = (100.0 + freq.sqrt() as f32 * 10.0 * cell.v * len).min(50_000.0);
    let bitrate_bps = (freq * 0.25).max(10.0);
    let c = &mut sim.capabilities;
    c.max_signal_range_m = c.max_signal_range_m.max(range_m);
    c.max_channel_bitrate_bps = c.max_channel_bitrate_bps.max(bitrate_bps);
    c.max_controlled_photon_ev = c.max_controlled_photon_ev.max((4.1357e-15 * freq) as f32);
    if range_m >= 1000.0 && sim.capabilities.first_signal_link_day.is_none() {
        sim.record_physical_first("First long-distance decoded signal channel (ChannelModel cached)", Some(agent), |c, d| {
            c.first_signal_link_day = Some(d);
        });
    }
    let p0 = &sim.assemblies[ant].parts[0];
    let n_parts = sim.assemblies[ant].parts.len() as u16;
    let tag = format!("signal channel {}", sim.assemblies[ant].instance_id.raw());
    sim.assemblies[ant].cache = Some(BehaviorCache::new(
        tag,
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
    for s in &mut sim.settlements {
        if s.pos.distance_2d_m(pos) <= f64::from(range_m) {
            s.symbols_received = s.symbols_received.saturating_add(16);
            s.signal_range_m = s.signal_range_m.max(range_m);
            s.signal_bitrate_bps = s.signal_bitrate_bps.max(bitrate_bps);
        }
    }
    outcome.signal_gain = 1.5;
}
