//! Electromagnetic operators. Everything here needs real parts in hand: two different metals in
//! an electrolyte make a cell whose energy comes from corroding the more reactive metal; a
//! magnet moved past a conductor induces a voltage from muscle work; a junction of differently
//! doped semiconductor switches; a switched conductor radiates.

use crate::engine::Simulation;
use crate::operators::{heat_part_over, OperatorContext, exert, held_by_mass, patch_index};
use soc_matter::{MaterialProps, MaterialTable, battery_voltage_v, chem, is_diode_junction};
use soc_mind::{ActionOp, ObsVec, OutcomeVec};
use soc_objects::{BehaviorCache, BehaviorCacheKind, CacheStatus, PhysicalPart};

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

fn record_voltage(sim: &mut Simulation, agent: soc_core::AgentId, v: f32, amps: f32) {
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
    let amps = f64::from(cell.v) / CELL_OHM;
    let want_j = f64::from(cell.v) * amps * ctx.busy_s();
    let pi = patch_index(sim, sim.humans[idx].pos);
    let work = draw_cell_energy(sim, cell, pi, want_j, table);
    if work <= 0.0 {
        return;
    }
    // With the circuit closed through a wet contact, the electrical work becomes heat.
    let (ca, ck) = cell.cathode;
    sim.assemblies[ca].parts[ck].add_heat(work);
    let delivered_a = (work / (CELL_OHM * ctx.busy_s())).sqrt() as f32;
    record_voltage(sim, agent, cell.v, delivered_a);
    sim.capabilities.max_delta_rx_harnessed = sim.capabilities.max_delta_rx_harnessed.max(cell.v / 2.2);
    wake(sim, idx, ObsVec::ELECTRICAL, (cell.v / 2.0).min(1.0));
    outcome.voltage_gain_v = cell.v;
    if cell.v > 40.0 {
        outcome.pain_incurred = 1.0;
    }
}

/// Deliver electrical work by consuming the anode and oxygen in the modeled cell.
fn draw_cell_energy(sim: &mut Simulation, cell: Cell, pi: usize, want_j: f64, table: &MaterialTable) -> f64 {
    let (aa, ak, aslot) = cell.anode;
    let mat = sim.assemblies[aa].parts[ak].mix.mat_ids[aslot];
    let Some(per_kg) = chem::corrode(table, mat, 1.0) else { return 0.0 };
    if per_kg.heat_j <= 0.0 {
        return 0.0;
    }
    let avail = sim.assemblies[aa].parts[ak].comp_kg[aslot] * 0.5;
    let o2_cap = sim.region.patches[pi].air.o2_kg * 0.1 / 0.3;
    let kg = (want_j / per_kg.heat_j).min(avail).min(o2_cap);
    let Some(c) = chem::corrode(table, mat, kg) else { return 0.0 };
    if c.input_kg <= 0.0 || !sim.assemblies[aa].parts[ak].transmute(aslot, c.input_kg, c.to, c.product_kg) {
        return 0.0;
    }
    {
        let patch = &mut sim.region.patches[pi];
        patch.air.o2_kg -= c.o2_kg;
        patch.sync();
    }
    sim.book(vec![(c.from, -c.input_kg), (chem::pool::OXYGEN, -c.o2_kg), (c.to, c.product_kg)]);
    c.heat_j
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

/// Forward-bias equivalent of a joined semiconductor pair and a resistive load.
#[derive(Debug, Clone, Copy)]
struct Junction {
    drop_v: f64,
    series_ohm: f64,
    settle_s: f64,
}

impl Junction {
    fn from_parts(a: &PhysicalPart, b: &PhysicalPart, table: &MaterialTable) -> Option<Self> {
        let pa = a.effective_props(table);
        let pb = b.effective_props(table);
        if !is_diode_junction(&pa, a.dopant_rx, &pb, b.dopant_rx) {
            return None;
        }
        let area = f64::from((a.geom.length_m * a.geom.width_m).min(b.geom.length_m * b.geom.width_m)).max(1e-9);
        let thickness = f64::from(a.geom.thickness_m + b.geom.thickness_m).max(1e-9);
        let bulk_ohms = |p: &PhysicalPart, mat: &MaterialProps| {
            f64::from(p.geom.thickness_m) / (area * 10.0_f64.powf(f64::from(mat.log10_elec_cond_s_m)))
        };
        let series_ohm = 2.0 * CELL_OHM + bulk_ohms(a, &pa) + bulk_ohms(b, &pb);
        let junction_f = 8.854e-12 * 8.0 * area / thickness;
        Some(Self {
            drop_v: 0.25 * f64::from(pa.bandgap_ev + pb.bandgap_ev),
            series_ohm,
            settle_s: 5.0 * series_ohm * junction_f,
        })
    }

    fn forward_amps(self, input_v: f64) -> f64 {
        (input_v - self.drop_v).max(0.0) / self.series_ohm
    }

    fn output_code(self, input: u8, supply_v: f64) -> u8 {
        let input_v = supply_v * f64::from(input) / 15.0;
        let output_v = self.forward_amps(input_v) * CELL_OHM;
        (15.0 * output_v / supply_v).round().clamp(0.0, 15.0) as u8
    }
}

fn switch(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let agent = sim.humans[idx].id;
    let held = held_by_mass(sim, idx);
    let Some(cell) = held_cell(sim, &held, table) else { return };
    let junction = held.iter().copied().find_map(|a| {
        let asm = &sim.assemblies[a];
        asm.joints.iter().find_map(|j| {
            let pa = &asm.parts[j.part_a_idx as usize];
            let pb = &asm.parts[j.part_b_idx as usize];
            Junction::from_parts(pa, pb, table).map(|model| (a, model))
        })
    });
    let Some((ja, circuit)) = junction else { return };
    let supply = f64::from(cell.v);
    let window = ctx.busy_s();
    if circuit.settle_s * 2.0 > window || circuit.output_code(15, supply) == 0 {
        return;
    }
    let amps = circuit.forward_amps(supply);
    let pi = patch_index(sim, sim.humans[idx].pos);
    let want_j = supply * amps * window * 0.5;
    let work = draw_cell_energy(sim, cell, pi, want_j, table);
    // Credit a transition only if the cell supplied enough energy to reach the high state.
    heat_part_over(sim, ja, 0, work, window);
    if work < supply * amps * circuit.settle_s {
        return;
    }

    let freq_hz = 1.0 / window;
    sim.capabilities.max_switching_freq_hz = sim.capabilities.max_switching_freq_hz.max(freq_hz);
    if sim.capabilities.first_switching_day.is_none() {
        sim.record_physical_first("First controlled transition in a powered semiconductor junction", Some(agent), |c, d| {
            c.first_switching_day = Some(d);
        });
    }
    let kind = BehaviorCacheKind::LookupTable {
        table: std::array::from_fn(|i| circuit.output_code(i as u8, supply)),
        switching_freq_hz: freq_hz,
    };
    let a = &mut sim.assemblies[ja];
    let p0 = &a.parts[0];
    let count = a.parts.len() as u16;
    if let Some(cache) = &mut a.cache
        && cache.kind == kind
        && cache.check_valid(p0.temp_k, p0.fatigue_damage, count)
    {
        cache.observe_stable_behavior();
    } else {
        let tag = format!("voltage-controlled junction {}", a.instance_id.raw());
        let mut cache = BehaviorCache::new(tag, kind, p0.temp_k, p0.fatigue_damage, count);
        cache.status = CacheStatus::Uncached;
        cache.stable_steps = 1;
        a.cache = Some(cache);
    }
    wake(sim, idx, ObsVec::BANDGAP, (supply as f32 / 2.0).min(1.0));
    outcome.signal_gain = 1.0;
}

const SIGNAL_LIGHT_SPEED_M_S: f64 = 299_792_458.0;
const BOLTZMANN_J_K: f64 = 1.380_649e-23;
const TOKEN_BITS: f64 = 64.0;

/// A conductor must have enough length and conductivity to couple to the channel.
fn antenna_length(a: &soc_objects::AssemblyInstance, table: &MaterialTable) -> Option<f64> {
    a.parts.iter()
        .filter(|p| p.geom.length_m >= 0.5 && p.effective_props(table).log10_elec_cond_s_m >= 5.0)
        .map(|p| f64::from(p.geom.length_m))
        .max_by(f64::total_cmp)
}

fn active_switch_hz(a: &soc_objects::AssemblyInstance) -> Option<f64> {
    let cache = a.cache.as_ref()?;
    match cache.kind {
        BehaviorCacheKind::LookupTable { switching_freq_hz, .. }
            if cache.eval_lut(15)? > cache.eval_lut(0)? => Some(switching_freq_hz),
        _ => None,
    }
}

/// A simple free-space channel. Short conductors couple poorly at long wavelengths, and
/// a receiver lifts the symbol out of noise only when its signal-to-noise margin is sufficient.
fn channel_at(
    power_w: f64,
    carrier_hz: f64,
    antenna_m: (f64, f64),
    distance_m: f64,
    receiver_k: f64,
    bitrate_bps: f64,
) -> Option<BehaviorCacheKind> {
    let wavelength = SIGNAL_LIGHT_SPEED_M_S / carrier_hz;
    let efficiency = |length_m: f64| (4.0 * length_m / wavelength).powi(2).min(1.0);
    let spreading = (wavelength / (std::f64::consts::TAU * 2.0 * distance_m)).powi(2).min(1.0);
    let received_w = power_w * spreading * efficiency(antenna_m.0) * efficiency(antenna_m.1);
    let noise_w = (BOLTZMANN_J_K * receiver_k * bitrate_bps).max(1e-15);
    (received_w >= 8.0 * noise_w).then(|| BehaviorCacheKind::ChannelModel {
        signal_strength_db: (10.0 * received_w.log10()) as f32,
        noise_floor_db: (10.0 * noise_w.log10()) as f32,
        delay_s: (distance_m / SIGNAL_LIGHT_SPEED_M_S) as f32,
        throughput_bps: bitrate_bps,
        range_m: distance_m as f32,
    })
}

fn radiate(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let agent = sim.humans[idx].id;
    let pos = sim.humans[idx].pos;
    let Some(token) = sim.humans[idx].mind.lexicon.entries.iter()
        .max_by_key(|word| word.usage_count).map(|word| word.token)
    else {
        return;
    };
    let held = held_by_mass(sim, idx);
    let Some(cell) = held_cell(sim, &held, table) else { return };
    let Some((ant, tx_length)) = held.iter().find_map(|&i| antenna_length(&sim.assemblies[i], table).map(|length| (i, length))) else {
        return;
    };
    let Some(tx_clock) = held.iter().filter_map(|&i| active_switch_hz(&sim.assemblies[i])).max_by(f64::total_cmp) else {
        return;
    };

    let secs = ctx.busy_s();
    let supply = f64::from(cell.v);
    let input_w = supply * supply / (2.0 * CELL_OHM);
    let carrier_hz = tx_clock;
    let target = sim.settlements.iter().enumerate().filter_map(|(i, s)| {
        let distance = s.pos.distance_2d_m(pos);
        // A local response is not a link between separate communities.
        if distance < 64.0 || s.population() == 0 {
            return None;
        }
        let rx_clock = s.goods.iter().filter_map(active_switch_hz).max_by(f64::total_cmp)?;
        let rx_antenna = s.goods.iter().filter_map(|a| antenna_length(a, table)).max_by(f64::total_cmp)?;
        let bitrate = tx_clock.min(rx_clock) * 0.5;
        if bitrate * secs < TOKEN_BITS {
            return None;
        }
        let receiver_k = sim.region.patch_at_pos(s.pos.x_m, s.pos.y_m).temp_k();
        channel_at(input_w, carrier_hz, (tx_length, rx_antenna), distance, receiver_k, bitrate)
            .map(|_| (i, distance, rx_antenna, bitrate, receiver_k))
    }).max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(&a.0)));
    let Some((i, distance, rx_length, bitrate, receiver_k)) = target else { return };

    let pi = patch_index(sim, pos);
    let energy = draw_cell_energy(sim, cell, pi, input_w * secs, table);
    // The signal's small energy ultimately thermalizes inside the modeled region.
    heat_part_over(sim, ant, 0, energy, secs);
    let Some(link) = channel_at(energy / secs, carrier_hz, (tx_length, rx_length), distance, receiver_k, bitrate) else {
        return;
    };
    let receiver = &mut sim.settlements[i];
    receiver.symbols_received = receiver.symbols_received.saturating_add(1);
    receiver.signal_range_m = receiver.signal_range_m.max(distance as f32);
    receiver.signal_bitrate_bps = receiver.signal_bitrate_bps.max(bitrate);
    let receiver_id = receiver.id;
    let decoded = String::from_utf8_lossy(&token).trim_end_matches('\0').to_owned();
    sim.push_causal_event(None, Some(agent), None, format!("Settlement {} decoded {decoded}", receiver_id.raw()));

    let c = &mut sim.capabilities;
    c.max_signal_range_m = c.max_signal_range_m.max(distance as f32);
    c.max_channel_bitrate_bps = c.max_channel_bitrate_bps.max(bitrate);
    c.max_controlled_photon_ev = c.max_controlled_photon_ev.max((4.1357e-15 * carrier_hz) as f32);
    if sim.capabilities.first_signal_link_day.is_none() {
        sim.record_physical_first("First symbol decoded by a distant receiver", Some(agent), |c, d| {
            c.first_signal_link_day = Some(d);
        });
    }
    let a = &mut sim.assemblies[ant];
    let p0 = &a.parts[0];
    let tag = format!("measured signal channel {}", a.instance_id.raw());
    a.cache = Some(BehaviorCache::new(tag, link, p0.temp_k, p0.fatigue_damage, a.parts.len() as u16));
    outcome.signal_gain = 1.0;
}

#[cfg(test)]
mod tests {
    use super::*;
    use soc_core::{MassLedger, ScenarioConfig, SeedSpec};
    use soc_matter::MaterialMix;
    use soc_mind::{ExperimentStrategy, IntendedAction};
    use soc_objects::{PartGeometry, PhysicalJoint};

    #[test]
    fn channel_needs_a_coupled_antenna_and_a_decodable_signal() {
        assert!(channel_at(0.001, 1e8, (0.75, 0.75), 150.0, 300.0, 1e3).is_some());
        assert!(channel_at(0.001, 1e8, (0.75, 0.75), 1e6, 300.0, 1e3).is_none());
        assert!(channel_at(0.001, 0.1, (0.75, 0.75), 150.0, 300.0, 1.0).is_none());
        assert!(channel_at(0.0, 1e8, (0.75, 0.75), 150.0, 300.0, 1e3).is_none());
    }

    #[test]
    fn powered_junction_cache_waits_for_stability_and_matches_physics() {
        let table = MaterialTable::builtin().unwrap();
        let mut sim = Simulation::new(ScenarioConfig {
            seed: SeedSpec::Fixed(17),
            fine_grid_size: 16,
            ..Default::default()
        }).unwrap();
        let agent = sim.humans[0].id;
        let pos = sim.humans[0].pos;
        let geo = PartGeometry::from_box_and_edge(0.1, 0.1, 0.001, 0.1, 1000.0, 1.0);
        for material in [81, 94, 121] {
            let part = PhysicalPart::new(sim.next_part(), MaterialMix::pure(material), geo, 0.1, 293.0);
            sim.spawn_assembly(part, pos, Some(agent), Some(agent));
        }
        let n = PhysicalPart::new(sim.next_part(), MaterialMix::pure(184), geo, 0.1, 293.0);
        let p = PhysicalPart::new(sim.next_part(), MaterialMix::pure(185), geo, 0.1, 293.0);
        let model = Junction::from_parts(&n, &p, table).unwrap();
        let j = sim.spawn_assembly(n, pos, Some(agent), Some(agent));
        let a = &mut sim.assemblies[j];
        a.parts.push(p);
        a.joints.push(PhysicalJoint {
            part_a_idx: 0, part_b_idx: 1, binding_mix: MaterialMix::pure(184),
            binding_mass_kg: 0.0, shear_limit_n: 1.0, torque_limit_nm: 1.0, tightness_0_1: 1.0,
        });
        sim.mass_ledger = MassLedger::from_start(&sim.inventory());
        sim.energy_ledger.start_j = sim.stored_energy_j(table);
        let held = sim.held_indices(agent);
        let supply = f64::from(held_cell(&sim, &held, table).unwrap().v);
        let action = OperatorContext {
            idx: 0, agent_id: agent, agent_pos: pos, focus_asm_idx: Some(j),
            dt_s: 1.0, world_span: 256.0,
            intent: IntendedAction {
                op: ActionOp::Switch, strategy: ExperimentStrategy::TryingThings,
                sweep_axis: None, sweep_target_delta: 0.0,
            },
        };
        let mut outcome = OutcomeVec::default();
        for _ in 1..BehaviorCache::STABLE_OBSERVATIONS {
            switch(&mut sim, action, table, &mut outcome);
            let cache = sim.assemblies[j].cache.as_ref().unwrap();
            assert!(cache.eval_lut(15).is_none());
        }
        switch(&mut sim, action, table, &mut outcome);
        let cache = sim.assemblies[j].cache.as_ref().unwrap();
        for input in 0..16 {
            assert_eq!(cache.eval_lut(input), Some(model.output_code(input, supply)));
        }
        assert!(cache.eval_lut(15) > cache.eval_lut(0));
        assert!(sim.capabilities.first_switching_day.is_some());
        assert!(sim.check_conservation(table).is_none());
    }
}
