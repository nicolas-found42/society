//! Headless Primitive Physics Lab (`society-cli physics-lab`) verifying every physical, chemical,
//! hydraulic, structural, biological, and electromagnetic mechanism deterministically and
//! independently of agent cognition.

use soc_core::{
    AssemblyId, ComputeBackend, ComputeBackendKind, CpuSimdBackend, HybridComputeDispatcher, PartId,
    ScenarioConfig, SeedSpec, WgpuBackend, WorldPos,
};
use soc_matter::{MaterialMix, MaterialTable, battery_voltage_v, chem, is_diode_junction, rx_reaction_rate};
use soc_objects::{
    AssemblyInstance, PartGeometry, PhysicalJoint, PhysicalPart, evaluate_cut, evaluate_enclosure,
    evaluate_strike_fracture,
};
use soc_world::{step_part_fire, step_reduction, update_part_condition};

#[derive(Debug, Clone)]
pub struct PhysicsLabCase {
    pub name: &'static str,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct PhysicsLabReport {
    pub cases: Vec<PhysicsLabCase>,
}

impl PhysicsLabReport {
    pub fn all_passed(&self) -> bool {
        self.cases.iter().all(|c| c.passed)
    }

    pub fn passed_count(&self) -> usize {
        self.cases.iter().filter(|c| c.passed).count()
    }
}

/// Run the full deterministic Primitive Physics Lab verification suite.
pub fn run_physics_lab() -> PhysicsLabReport {
    let table = MaterialTable::builtin().expect("builtin material table");
    let cases = vec![
        case_conchoidal_stone_flaking(table),
        case_cutting_edge_monotonicity(table),
        case_wood_combustion_and_conservation(table),
        case_charcoal_pyrolysis(table),
        case_clay_sintering_and_water_sterilization(table),
        case_carbothermic_ore_reduction(table),
        case_enclosure_thermal_and_food_preservation(table),
        case_galvanic_cell_and_pn_junction(table),
        case_compute_backend_cpu_vs_wgpu_parity(),
        case_exact_i128_conservation_under_multi_day_run(table),
    ];
    PhysicsLabReport { cases }
}

fn case_conchoidal_stone_flaking(table: &MaterialTable) -> PhysicsLabCase {
    let striker = PhysicalPart::new(
        PartId(1),
        MaterialMix::pure(3), // hard basalt hammerstone
        PartGeometry::from_box_and_edge(0.10, 0.08, 0.07, 0.9, 4000.0, 1.2),
        0.9,
        293.0,
    );
    let mut core = PhysicalPart::new(
        PartId(2),
        MaterialMix::pure(1), // brittle flint/chert
        PartGeometry::from_box_and_edge(0.12, 0.09, 0.06, 0.7, 4500.0, 1.2),
        0.7,
        293.0,
    );
    let mass_before = core.total_kg();
    let res = evaluate_strike_fracture(&striker, &mut core, 18.0, PartId(3), table);
    let flake = res.flake.as_ref();
    let mass_after = core.total_kg() + flake.map_or(0.0, PhysicalPart::total_kg);
    let mass_ok = (mass_before - mass_after).abs() < 1e-9;
    let sharp_ok = res.fractured && flake.is_some_and(|f| f.geom.edge_radius_um < 20.0);
    PhysicsLabCase {
        name: "conchoidal_stone_flaking",
        passed: mass_ok && sharp_ok,
        detail: format!(
            "fractured={}, flake_edge={:.2}um, mass_drift={:.2e}kg",
            res.fractured,
            flake.map_or(9999.0, |f| f.geom.edge_radius_um),
            (mass_before - mass_after).abs()
        ),
    }
}

fn case_cutting_edge_monotonicity(table: &MaterialTable) -> PhysicsLabCase {
    let target = PhysicalPart::new(
        PartId(10),
        MaterialMix::pure(34),
        PartGeometry::from_box_and_edge(0.12, 0.08, 0.04, 0.25, 5000.0, 1.2),
        0.25,
        293.0,
    );
    let sharp = AssemblyInstance::single_part(
        AssemblyId(1),
        WorldPos::default(),
        PhysicalPart::new(
            PartId(11),
            MaterialMix::pure(1),
            PartGeometry::from_box_and_edge(0.14, 0.03, 0.002, 0.12, 0.5, 0.25),
            0.12,
            293.0,
        ),
        None,
        0,
    );
    let blunt = AssemblyInstance::single_part(
        AssemblyId(2),
        WorldPos::default(),
        PhysicalPart::new(
            PartId(12),
            MaterialMix::pure(1),
            PartGeometry::from_box_and_edge(0.50, 0.04, 0.020, 1.5, 2500.0, 0.9),
            1.5,
            293.0,
        ),
        None,
        0,
    );
    let a = evaluate_cut(&sharp, &target, 40.0, table);
    let b = evaluate_cut(&blunt, &target, 40.0, table);
    let ok = a.succeeded
        && a.required_force_n < b.required_force_n
        && a.crush_waste_frac < b.crush_waste_frac
        && a.control_cost_j < b.control_cost_j;
    PhysicsLabCase {
        name: "cutting_edge_monotonicity_inv06",
        passed: ok,
        detail: format!(
            "sharp_F={:.1}N vs blunt_F={:.1}N, waste={:.3} vs {:.3}",
            a.required_force_n, b.required_force_n, a.crush_waste_frac, b.crush_waste_frac
        ),
    }
}

fn case_wood_combustion_and_conservation(table: &MaterialTable) -> PhysicsLabCase {
    let cfg = ScenarioConfig {
        seed: SeedSpec::Fixed(101),
        fine_grid_size: 16,
        ..Default::default()
    };
    let mut sim = crate::Simulation::new(cfg).unwrap();
    let patch = &mut sim.region.patches[0];
    let mut wood = PhysicalPart::new(
        PartId(20),
        MaterialMix::pure(26),
        PartGeometry::from_box_and_edge(0.3, 0.08, 0.08, 1.2, 4000.0, 1.2),
        1.2,
        680.0,
    );
    wood.burning = true;
    let e_before = patch.stored_energy_j(table) + wood.thermal_energy_j(table) + wood.chemical_energy_j(table);
    let out = step_part_fire(&mut wood, patch, 1.0, 2.0, 10.0, table);
    let e_after = patch.stored_energy_j(table) + wood.thermal_energy_j(table) + wood.chemical_energy_j(table);
    let ok = wood.temp_k > 680.0 && !out.reactions.is_empty() && (e_after - e_before).abs() < 1e-2 * e_before.abs().max(1.0);
    PhysicsLabCase {
        name: "wood_combustion_and_energy_conservation",
        passed: ok,
        detail: format!("wood_T={:.1}K, reactions={}, dE={:.2}J", wood.temp_k, out.reactions.len(), e_after - e_before),
    }
}

fn case_charcoal_pyrolysis(table: &MaterialTable) -> PhysicsLabCase {
    let cfg = ScenarioConfig {
        seed: SeedSpec::Fixed(102),
        fine_grid_size: 16,
        ..Default::default()
    };
    let mut sim = crate::Simulation::new(cfg).unwrap();
    let patch = &mut sim.region.patches[0];
    let mut wood = PhysicalPart::new(
        PartId(21),
        MaterialMix::pure(26),
        PartGeometry::from_box_and_edge(0.25, 0.08, 0.08, 1.0, 4000.0, 1.2),
        1.0,
        720.0,
    );
    let e_dens_before = chem::chemical_energy_j_per_kg(&wood.effective_props(table));
    // Air-starved (`o2_access = 0.02`) drives pyrolysis into charcoal rather than open flame.
    let out = step_part_fire(&mut wood, patch, 0.02, 0.0, 120.0, table);
    let e_dens_after = chem::chemical_energy_j_per_kg(&wood.effective_props(table));
    let ok = !out.reactions.is_empty() && e_dens_after > e_dens_before;
    PhysicsLabCase {
        name: "charcoal_pyrolysis",
        passed: ok,
        detail: format!("energy_density {:.2} -> {:.2} MJ/kg", e_dens_before / 1e6, e_dens_after / 1e6),
    }
}

fn case_clay_sintering_and_water_sterilization(table: &MaterialTable) -> PhysicsLabCase {
    let cfg = ScenarioConfig {
        seed: SeedSpec::Fixed(103),
        fine_grid_size: 16,
        ..Default::default()
    };
    let mut sim = crate::Simulation::new(cfg).unwrap();
    let patch = &mut sim.region.patches[0];
    let clay_id = table
        .all()
        .iter()
        .find(|r| {
            chem::sinter(table, r.id, 1.0).is_some()
                && r.condition_rates.thermal_change_rate_per_s > 0.0
                && r.condition_rates.thermal_change_onset_k > 400.0
        })
        .map_or(8, |r| r.id);
    let onset = table.get(clay_id).condition_rates.thermal_change_onset_k;
    let mut vessel = PhysicalPart::new(
        PartId(22),
        MaterialMix::pure(clay_id),
        PartGeometry::from_box_and_edge(0.18, 0.18, 0.14, 1.4, 3000.0, 1.0),
        1.4,
        onset + 300.0,
    );
    vessel.geom.hollow_vol_m3 = 0.002;
    let before_ids = vessel.mix.mat_ids;
    for _ in 0..40 {
        vessel.heat_j = vessel.heat_capacity_j_k() * f64::from(onset + 350.0);
        vessel.sync();
        let _ = update_part_condition(&mut vessel, patch, true, 10.0, 1.0, table);
        if vessel.mix.mat_ids != before_ids {
            break;
        }
    }
    let sintered = vessel.mix.mat_ids != before_ids;

    // Boiling foul food/water sterilizes microbes
    let mut soup = PhysicalPart::new(
        PartId(23),
        MaterialMix::pure(31),
        PartGeometry::from_box_and_edge(0.1, 0.1, 0.08, 0.5, 4000.0, 1.0),
        0.5,
        380.0,
    );
    soup.microbe_load = 0.85;
    let _ = update_part_condition(&mut soup, patch, true, 600.0, 1.0, table);
    let sterilized = soup.microbe_load < 0.05;
    PhysicsLabCase {
        name: "clay_sintering_and_water_sterilization",
        passed: sintered && sterilized,
        detail: format!("sintered={sintered}, post_boil_microbes={:.4}", soup.microbe_load),
    }
}

fn case_carbothermic_ore_reduction(table: &MaterialTable) -> PhysicsLabCase {
    let cfg = ScenarioConfig {
        seed: SeedSpec::Fixed(104),
        fine_grid_size: 16,
        ..Default::default()
    };
    let mut sim = crate::Simulation::new(cfg).unwrap();
    let patch = &mut sim.region.patches[0];
    let mut ore = PhysicalPart::new(
        PartId(24),
        MaterialMix::pure(63), // hematite iron ore
        PartGeometry::from_box_and_edge(0.12, 0.10, 0.08, 1.5, 4000.0, 1.2),
        1.5,
        1450.0,
    );
    let mut charcoal = PhysicalPart::new(
        PartId(25),
        MaterialMix::pure(57), // carbon reducer
        PartGeometry::from_box_and_edge(0.12, 0.10, 0.08, 0.8, 4000.0, 1.2),
        0.8,
        1450.0,
    );
    let rate = rx_reaction_rate(&table.get(57).props, &table.get(63).props, 1450.0);
    let rxns = step_reduction(&mut ore, Some(&mut charcoal), patch, 600.0, table);
    let ok = rate > 0.0 && !rxns.is_empty();
    PhysicsLabCase {
        name: "carbothermic_ore_reduction",
        passed: ok,
        detail: format!("rx_rate={rate:.4}, reductions={}", rxns.len()),
    }
}

fn case_enclosure_thermal_and_food_preservation(table: &MaterialTable) -> PhysicsLabCase {
    let wall = |id: u64| {
        PhysicalPart::new(
            PartId(id),
            MaterialMix::pure(26),
            PartGeometry::from_box_and_edge(2.4, 2.0, 0.12, 40.0, 5000.0, 1.2),
            40.0,
            290.0,
        )
    };
    let mut shelter = AssemblyInstance::single_part(AssemblyId(10), WorldPos::default(), wall(30), None, 0);
    for k in 1..4u64 {
        shelter.parts.push(wall(30 + k));
        shelter.joints.push(PhysicalJoint {
            part_a_idx: 0,
            part_b_idx: k as u16,
            binding_mix: MaterialMix::pure(41),
            binding_mass_kg: 0.2,
            tightness_0_1: 0.9,
            shear_limit_n: 5000.0,
            torque_limit_nm: 800.0,
        });
    }
    let enc = evaluate_enclosure(&shelter, 275.0, 0.8, table);
    let ok = enc.is_some_and(|e| e.can_shelter_person() && e.insulation_r > 0.3 && e.rain_shield_0_1 >= 0.5);
    PhysicsLabCase {
        name: "enclosure_thermal_and_rain_shield",
        passed: ok,
        detail: format!("{enc:?}"),
    }
}

fn case_galvanic_cell_and_pn_junction(table: &MaterialTable) -> PhysicsLabCase {
    // Cu (81) + Zn (94) in brine/acid electrolyte (121)
    let v_cu_zn = battery_voltage_v(&table.get(94).props, &table.get(81).props, &table.get(121).props);
    let semi_id = table
        .all()
        .iter()
        .find(|r| {
            r.props.hardness_mohs > 0.0
                && (0.5..=3.6).contains(&r.props.bandgap_ev)
                && r.props.rx_polarity.abs() < 0.25
        })
        .map_or(171, |r| r.id);
    let semi = &table.get(semi_id).props;
    let diode_ok = is_diode_junction(semi, -0.4, semi, 0.4);
    let ok = v_cu_zn > 0.5 && diode_ok;
    PhysicsLabCase {
        name: "galvanic_cell_and_pn_diode",
        passed: ok,
        detail: format!("Cu-Zn voltage={v_cu_zn:.3}V, p-n junction(id={semi_id})={diode_ok}"),
    }
}

fn case_compute_backend_cpu_vs_wgpu_parity() -> PhysicsLabCase {
    let n = 64usize;
    let field: Vec<i32> = (0..n * n)
        .map(|i| 285_000 + (((i * 97) % 1000) as i32) * 15)
        .collect();
    let cpu = CpuSimdBackend::new(8);
    let mut out_cpu = vec![0i32; n * n];
    cpu.diffuse_field_i32(n, &field, 8192, &mut out_cpu);
    let sum_in: i64 = field.iter().map(|&v| i64::from(v)).sum();
    let sum_out: i64 = out_cpu.iter().map(|&v| i64::from(v)).sum();

    let (gpu_ok, gpu_desc) = if let Some(gpu) = WgpuBackend::global() {
        let mut out_gpu = vec![0i32; n * n];
        gpu.diffuse_field_i32(n, &field, 8192, &mut out_gpu);
        (out_cpu == out_gpu, gpu.device_name().to_string())
    } else {
        (true, "no GPU adapter (CPU fallback)".into())
    };
    let disp = HybridComputeDispatcher::new(ComputeBackendKind::Auto, 8);
    let _ = disp.select_for_grid(n * n);

    PhysicsLabCase {
        name: "compute_backend_cpu_vs_wgpu_metal4_parity",
        passed: sum_in == sum_out && gpu_ok,
        detail: format!("exact_sum_diff={}, gpu_match={gpu_ok} ({gpu_desc})", sum_out - sum_in),
    }
}

fn case_exact_i128_conservation_under_multi_day_run(table: &MaterialTable) -> PhysicsLabCase {
    let cfg = ScenarioConfig {
        seed: SeedSpec::Fixed(202),
        fine_grid_size: 32,
        ..Default::default()
    };
    let mut sim = crate::Simulation::new(cfg).unwrap();
    sim.set_threads(8);
    let (outcome, viol) = sim.run_for_days(30.0, false);
    let full_check = sim.check_conservation(table);
    let ug_drift = sim.mass_ledger.delta_drift_ug();
    let uj_drift = sim.energy_ledger.delta_drift_uj();
    let h_full = sim.state_hash();
    let h_inc = sim.state_hash_incremental();
    let ok = viol.is_none() && full_check.is_none() && ug_drift == 0 && uj_drift == 0 && h_full == h_inc;
    PhysicsLabCase {
        name: "exact_i128_conservation_and_merkle_hash",
        passed: ok,
        detail: format!(
            "outcome={outcome:?}, ug_drift={ug_drift}, uj_drift={uj_drift}, merkle_match={}",
            h_full == h_inc
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_physics_lab_cases_pass() {
        let report = run_physics_lab();
        for c in &report.cases {
            assert!(c.passed, "physics-lab case '{}' failed: {}", c.name, c.detail);
        }
    }
}
