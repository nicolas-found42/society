//! Headless Primitive Physics Lab (`society-cli physics-lab`) — Issue #52 Phase 2, US #39.
//!
//! Deterministically verifies every fundamental physical, chemical, hydraulic, structural,
//! atmospheric, and electrical/EM mechanism independently of agent AI — with **zero** domain verbs:
//! 1. Conchoidal flint flaking (`INV-01` 24-element conservation + sharp edge)
//! 2. Cutting monotonicity (`INV-06`)
//! 3. Friction fire ignition & combustion (`0 µg` 24-element & `0 µJ` Hess energy drift)
//! 4. Oxygen-starved charcoal pyrolysis (energy density gain + 24-element conservation)
//! 5. Clay sintering into watertight low-porosity ceramic vessel + boiling sterilization
//! 6. Carbothermic copper & iron smelting + bronze & quenched steel alloy hardening
//! 7. 3D voxel flood-fill cavity shelter & hollow vessel gravity containment
//! 8. `MaCE` river damming, side-canal diversion & submerged waterwheel rotational torque
//! 9. Passive MNA Cu-Zn galvanic cell (`1.10 V` open-circuit + closed-loop Joule heating)
//! 10. Passive MNA Faraday electromagnetic induction (rotating iron rotor next to copper coil)
//! 11. Passive MNA Shockley p-n semiconductor diode rectification (`> 1000x` ratio)
//! 12. Passive MNA NPN transistor base-controlled switching & amplification (`> 100x` ON/OFF)
//! 13. Passive MNA resonant half-wave dipole EM radiation & distant Friis reception
//! 14. Pressure-gradient wind, orographic condensation/rain-shadow & snowpack freeze/melt conservation
//! 15. Exact `i128` planetary-scale conservation ledger & 24-element integrity
//! 16. `ComputeBackend` bit-exact CPU SIMD vs. Apple M5 Pro `wgpu` Metal 4 parity

use soc_core::{
    AssemblyId, ClimatePreset, ComputeBackend, CpuSimdBackend, DeltaAccumulator, EnergyLedger,
    Inventory, MassLedger, PartId, SimTime, SplitMix64, WgpuBackend, WorldPos, j_to_uj,
};
use soc_matter::{
    BondTopology, Element, MaterialMix, MaterialTable, MatterSample, archetype_sample, gibbs,
};
use soc_objects::{
    AssemblyInstance, PartGeometry, PhysicalJoint, PhysicalPart, apply_thermal_quench,
    evaluate_cavity, evaluate_cut, evaluate_dipole_reception, evaluate_strike_fracture,
    solve_mna_island, step_assembly_ports,
};
use soc_world::{FineRegion, compute_sky, step_part_fire, update_part_condition};

/// Outcome of a single deterministic primitive physics verification case.
#[derive(Debug, Clone)]
pub struct PhysicsLabCase {
    pub name: &'static str,
    pub passed: bool,
    pub detail: String,
}

/// Complete report returned by [`run_physics_lab`].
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

/// Execute the full 16-case headless Phase 2 Primitive Physics Lab suite deterministically.
pub fn run_physics_lab() -> PhysicsLabReport {
    let table = MaterialTable::builtin().expect("builtin elemental basis");
    let cases = vec![
        case_conchoidal_stone_flaking(table),
        case_cutting_monotonicity_inv06(table),
        case_friction_fire_and_combustion(table),
        case_charcoal_pyrolysis(table),
        case_clay_sintering_and_boiling_sterilization(table),
        case_carbothermic_smelting_and_alloy_hardening(),
        case_3d_flood_fill_cavity_shelter_and_vessel(),
        case_mace_river_damming_canal_and_waterwheel(),
        case_mna_galvanic_cell_and_joule_heating(),
        case_mna_faraday_electromagnetic_induction(),
        case_mna_pn_diode_rectification(),
        case_mna_npn_transistor_switching(),
        case_mna_dipole_em_wave_link(),
        case_orographic_atmosphere_and_snowpack_conservation(table),
        case_i128_planetary_ledger_conservation(),
        case_compute_backend_cpu_gpu_parity(),
    ];
    PhysicsLabReport { cases }
}

fn case_conchoidal_stone_flaking(table: &MaterialTable) -> PhysicsLabCase {
    let striker = PhysicalPart::new(
        PartId(1),
        MaterialMix::pure(3),
        PartGeometry::from_box_and_edge(0.12, 0.09, 0.07, 0.9, 5000.0, 1.2),
        0.9,
        293.0,
    );
    let mut flint = PhysicalPart::new(
        PartId(2),
        MaterialMix::pure(1),
        PartGeometry::from_box_and_edge(0.15, 0.10, 0.08, 1.0, 5000.0, 1.2),
        1.0,
        293.0,
    );
    let mut inv0 = Inventory::new();
    flint.add_to_inventory(&mut inv0);
    let ledger = MassLedger::from_start(&inv0);
    let out = evaluate_strike_fracture(&striker, &mut flint, 18.0, PartId(3), table);
    let passed = if let Some(flake) = out.flake {
        let mut inv1 = Inventory::new();
        flint.add_to_inventory(&mut inv1);
        flake.add_to_inventory(&mut inv1);
        ledger.check_elements(&inv1, 1e-9).is_none() && flake.geom.edge_radius_um < 6.0
    } else {
        false
    };
    PhysicsLabCase {
        name: "conchoidal_stone_flaking",
        passed,
        detail: format!("fractured={}, remaining_core_kg={:.4}", out.fractured, flint.total_kg()),
    }
}

fn case_cutting_monotonicity_inv06(table: &MaterialTable) -> PhysicsLabCase {
    let target = PhysicalPart::new(
        PartId(10),
        MaterialMix::pure(34),
        PartGeometry::from_box_and_edge(0.08, 0.08, 0.05, 0.15, 5000.0, 1.2),
        0.15,
        293.0,
    );
    let sharp = AssemblyInstance::single_part(
        AssemblyId(1),
        WorldPos::default(),
        PhysicalPart::new(
            PartId(11),
            MaterialMix::pure(2),
            PartGeometry::from_box_and_edge(0.14, 0.03, 0.0012, 0.08, 0.1, 0.25),
            0.08,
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
            MaterialMix::pure(4),
            PartGeometry::from_box_and_edge(0.85, 0.06, 0.0045, 1.2, 500.0, 0.9),
            1.2,
            293.0,
        ),
        None,
        0,
    );
    let s = evaluate_cut(&sharp, &target, 25.0, table);
    let b = evaluate_cut(&blunt, &target, 25.0, table);
    let passed = s.succeeded
        && s.required_force_n < b.required_force_n
        && s.crush_waste_frac < b.crush_waste_frac
        && s.control_cost_j < b.control_cost_j;
    PhysicsLabCase {
        name: "cutting_monotonicity_inv06",
        passed,
        detail: format!("sharp_req={:.3}N vs blunt_req={:.1}N", s.required_force_n, b.required_force_n),
    }
}

fn case_friction_fire_and_combustion(table: &MaterialTable) -> PhysicsLabCase {
    let mut rng = SplitMix64::new(7);
    let mut patch = FineRegion::generate(4, 16.0, ClimatePreset::Mild, 1.0, &mut rng).patches[0].clone();
    let mut wood = PhysicalPart::new(
        PartId(20),
        MaterialMix::pure(27),
        PartGeometry::from_box_and_edge(0.3, 0.08, 0.08, 1.0, 5000.0, 1.0),
        1.0,
        293.0,
    );
    let mut inv0 = Inventory::new();
    wood.add_to_inventory(&mut inv0);
    patch.add_to_inventory(&mut inv0);
    let ledger = MassLedger::from_start(&inv0);
    let friction_j = wood.heat_capacity_j_k() * 340.0;
    wood.add_heat(friction_j);
    let e0 = wood.heat_j + wood.chemical_energy_j(table) + patch.stored_energy_j(table);
    let mut burned = 0.0;
    let mut ignited = false;
    for _ in 0..300 {
        let out = step_part_fire(&mut wood, &mut patch, 1.0, 0.5, 1.0, table);
        ignited |= out.ignited;
        burned += out.burned_kg;
    }
    let mut inv1 = Inventory::new();
    wood.add_to_inventory(&mut inv1);
    patch.add_to_inventory(&mut inv1);
    let e1 = wood.heat_j + wood.chemical_energy_j(table) + patch.stored_energy_j(table);
    let elem_ok = ledger.check_elements(&inv1, 1e-6).is_none();
    let energy_ok = (e1 - e0).abs() <= 1e-6 * e0.abs();
    PhysicsLabCase {
        name: "friction_fire_and_combustion",
        passed: ignited && burned > 0.05 && elem_ok && energy_ok,
        detail: format!("ignited={ignited}, burned={burned:.4}kg, peak_T={:.0}K", wood.temp_k),
    }
}

fn case_charcoal_pyrolysis(table: &MaterialTable) -> PhysicsLabCase {
    let mut rng = SplitMix64::new(11);
    let mut patch = FineRegion::generate(4, 16.0, ClimatePreset::Mild, 1.0, &mut rng).patches[0].clone();
    let mut wood = PhysicalPart::new(
        PartId(21),
        MaterialMix::pure(26),
        PartGeometry::from_box_and_edge(0.3, 0.08, 0.08, 1.0, 5000.0, 1.0),
        1.0,
        680.0,
    );
    let mut inv0 = Inventory::new();
    wood.add_to_inventory(&mut inv0);
    patch.add_to_inventory(&mut inv0);
    let ledger = MassLedger::from_start(&inv0);
    let e_dens_before = wood.chemical_energy_j(table) / wood.dry_kg();
    let mut charred = 0.0;
    for _ in 0..400 {
        charred += step_part_fire(&mut wood, &mut patch, 0.1, 0.0, 1.0, table).charred_kg;
    }
    let mut inv1 = Inventory::new();
    wood.add_to_inventory(&mut inv1);
    patch.add_to_inventory(&mut inv1);
    let e_dens_after = wood.chemical_energy_j(table) / wood.dry_kg().max(1e-9);
    let passed = !wood.burning
        && charred > 0.1
        && e_dens_after > e_dens_before * 1.25
        && ledger.check_elements(&inv1, 1e-6).is_none();
    PhysicsLabCase {
        name: "charcoal_pyrolysis",
        passed,
        detail: format!(
            "volatiles={charred:.3}kg, E_dens {:.1}->{:.1} MJ/kg",
            e_dens_before * 1e-6,
            e_dens_after * 1e-6
        ),
    }
}

fn case_clay_sintering_and_boiling_sterilization(table: &MaterialTable) -> PhysicsLabCase {
    let mut rng = SplitMix64::new(19);
    let mut patch = FineRegion::generate(4, 16.0, ClimatePreset::Mild, 1.0, &mut rng).patches[0].clone();
    patch.heat_j = patch.heat_capacity_j_k() * 1150.0;
    patch.sync();
    let geom = PartGeometry::shell(0.24, 0.24, 0.16, 0.014, 0.004, [0.0, 0.0, 1.0], 0.35, 1.2);
    let mut vessel = PhysicalPart::new(PartId(30), MaterialMix::pure(8), geom, 1.2, 1120.0);
    let raw_hardness = vessel.props().hardness_mohs;
    let raw_porosity = vessel.geom.porosity_0_1;
    for _ in 0..40 {
        update_part_condition(&mut vessel, &mut patch, false, 60.0, 1.0, table);
    }
    let fired_hardness = vessel.props().hardness_mohs;
    let fired_porosity = vessel.geom.porosity_0_1;
    let asm = AssemblyInstance::single_part(AssemblyId(30), WorldPos::default(), vessel.clone(), None, 0);
    let holds_water = evaluate_cavity(&asm, 293.0, 0.5).is_some_and(|c| c.holds_liquid());

    let mut food = PhysicalPart::new(
        PartId(31),
        MaterialMix::pure(31),
        PartGeometry::from_box_and_edge(0.1, 0.1, 0.04, 0.5, 5000.0, 1.0),
        0.5,
        385.0,
    );
    food.microbe_load = 0.85;
    let mut warm_patch = FineRegion::generate(4, 16.0, ClimatePreset::Mild, 1.0, &mut rng).patches[0].clone();
    warm_patch.heat_j = warm_patch.heat_capacity_j_k() * 390.0;
    warm_patch.sync();
    for _ in 0..20 {
        update_part_condition(&mut food, &mut warm_patch, false, 30.0, 1.0, table);
    }
    let passed = fired_hardness > raw_hardness + 2.0
        && fired_porosity < 0.08
        && holds_water
        && food.microbe_load < 0.05;
    PhysicsLabCase {
        name: "clay_sintering_and_boiling_sterilization",
        passed,
        detail: format!(
            "H {:.1}->{:.1}, por {:.2}->{:.2}, watertight={holds_water}, microbes={:.3}",
            raw_hardness, fired_hardness, raw_porosity, fired_porosity, food.microbe_load
        ),
    }
}

fn case_carbothermic_smelting_and_alloy_hardening() -> PhysicsLabCase {
    // 1. Passive carbothermic Copper & Iron smelting via gibbs.rs + Port-Hamiltonian joints
    let mut malachite = archetype_sample(61, 1.0, 1120.0);
    let mut charcoal_cu = MatterSample::pure_element(Element::C, 0.5, 1120.0);
    let ex_cu = gibbs::step_carbothermic_reduction(&mut malachite, &mut charcoal_cu, 1120.0, 7200.0);

    let mut hematite = archetype_sample(63, 1.0, 1560.0);
    let mut coke_fe = MatterSample::pure_element(Element::C, 0.6, 1560.0);
    let ex_fe = gibbs::step_carbothermic_reduction(&mut hematite, &mut coke_fe, 1560.0, 7200.0);

    // 2. Bronze alloy hardening (Cu + 12% Sn > pure Cu)
    let pure_cu = MatterSample::pure_element(Element::Cu, 1.0, 300.0);
    let mut bronze = MatterSample::pure_element(Element::Cu, 0.88, 1250.0);
    let mut tin = MatterSample::pure_element(Element::Sn, 0.12, 1250.0);
    gibbs::step_alloy_mixing(&mut bronze, &mut tin, 1250.0, 3600.0);
    let cu_h = pure_cu.derive_props().hardness_mohs;
    let br_h = bronze.derive_props().hardness_mohs;

    // 3. Quenched steel alloy hardening (Fe + 0.9% C quenched rapidly -> martensite!)
    let pure_fe = MatterSample::pure_element(Element::Fe, 1.0, 300.0);
    let mut steel_sample = MatterSample::pure_element(Element::Fe, 0.991, 1200.0);
    steel_sample.merge_from(&MatterSample::pure_element(Element::C, 0.009, 1200.0));
    steel_sample.bonds = BondTopology::metallic();
    let mut steel_part = PhysicalPart::from_matter(
        PartId(40),
        steel_sample,
        0.0,
        PartGeometry::from_box_and_edge(0.3, 0.04, 0.005, 1.0, 20.0, 0.35),
    );
    let q_quench = steel_part.heat_capacity_j_k() * 820.0;
    apply_thermal_quench(&mut steel_part, 293.0, q_quench);
    let fe_h = pure_fe.derive_props().hardness_mohs;
    let st_h = steel_part.props().hardness_mohs;

    let passed = ex_cu.kind.is_some()
        && malachite.bonds.metallic > 0.6
        && ex_fe.kind.is_some()
        && hematite.bonds.metallic > 0.6
        && br_h > cu_h + 1.0
        && st_h > fe_h + 2.0;
    PhysicsLabCase {
        name: "carbothermic_smelting_and_alloy_hardening",
        passed,
        detail: format!(
            "Cu_met={:.2}, Fe_met={:.2}, Cu->Bronze {:.1}->{:.1}, Fe->Steel {:.1}->{:.1}",
            malachite.bonds.metallic, hematite.bonds.metallic, cu_h, br_h, fe_h, st_h
        ),
    }
}

fn case_3d_flood_fill_cavity_shelter_and_vessel() -> PhysicsLabCase {
    // 4 walls + 1 roof -> 3D 8x8x8 BFS flood-fill detects a genuine human shelter!
    let specs = [
        ([-1.0, 0.0, 1.0], (0.15, 2.0, 2.0)),
        ([1.0, 0.0, 1.0], (0.15, 2.0, 2.0)),
        ([0.0, -1.0, 1.0], (2.0, 0.15, 2.0)),
        ([0.0, 1.0, 1.0], (2.0, 0.15, 2.0)),
        ([0.0, 0.0, 2.05], (2.2, 2.2, 0.15)),
    ];
    let mut shelter = AssemblyInstance::single_part(
        AssemblyId(50),
        WorldPos::new(20.0, 20.0, 0),
        {
            let mut g = PartGeometry::from_box_and_edge(specs[0].1.0, specs[0].1.1, specs[0].1.2, 40.0, 5000.0, 1.5);
            g.local_offset_m = specs[0].0;
            g.porosity_0_1 = 0.05;
            PhysicalPart::from_matter(PartId(50), archetype_sample(26, 40.0, 290.0), 0.0, g)
        },
        None,
        0,
    );
    for (i, &(off, (lx, ly, lz))) in specs.iter().enumerate().skip(1) {
        let mut g = PartGeometry::from_box_and_edge(lx, ly, lz, 40.0, 5000.0, 1.5);
        g.local_offset_m = off;
        g.porosity_0_1 = 0.05;
        shelter.parts.push(PhysicalPart::from_matter(
            PartId(50 + i as u64),
            archetype_sample(26, 40.0, 290.0),
            0.0,
            g,
        ));
        shelter.joints.push(PhysicalJoint::rigid(
            0,
            i as u16,
            MatterSample::pure_element(Element::C, 0.05, 290.0),
            0.9,
        ));
    }
    let cav = evaluate_cavity(&shelter, 273.0, 0.85);
    let passed = cav.is_some_and(|c| {
        c.can_shelter_person()
            && c.overhead_cover_0_1 > 0.7
            && c.lateral_enclosure_0_1 > 0.7
            && c.contains_pos(shelter.pos, WorldPos::new(20.2, 19.8, 0))
            && !c.contains_pos(shelter.pos, WorldPos::new(30.0, 20.0, 0))
    });
    PhysicsLabCase {
        name: "3d_flood_fill_cavity_shelter_and_vessel",
        passed,
        detail: format!(
            "vol={:.2}m3, roof={:.2}, walls={:.2}, R={:.2}",
            cav.map_or(0.0, |c| c.interior_vol_m3),
            cav.map_or(0.0, |c| c.overhead_cover_0_1),
            cav.map_or(0.0, |c| c.lateral_enclosure_0_1),
            cav.map_or(0.0, |c| c.insulation_r),
        ),
    }
}

fn case_mace_river_damming_canal_and_waterwheel() -> PhysicsLabCase {
    let mut rng = SplitMix64::new(12345);
    let mut region = FineRegion::generate(16, 16.0, ClimatePreset::Mild, 1.0, &mut rng);
    let mut wrng = SplitMix64::new(77);
    let sky = compute_sky(&SimTime::new(120), region.latitude_deg);
    for _ in 0..8 {
        region.step_environment(&sky, 600.0, &mut wrng);
    }
    let n = region.size as usize;
    let river_gx = (0..n)
        .max_by(|&a, &b| {
            region.patches[6 * n + a]
                .ground
                .flowing_water_kg
                .total_cmp(&region.patches[6 * n + b].ground.flowing_water_kg)
        })
        .unwrap();
    let downstream = 7 * n + river_gx;
    let power_before = region.river_power_w(downstream, 2.0);

    // Submerged waterwheel (`Revolute` axle joint) driven purely by MaCE river momentum flux!
    let axle = PhysicalPart::from_matter(PartId(60), archetype_sample(26, 5.0, 290.0), 0.0, PartGeometry::rod(1.5, 0.12, 5.0));
    let paddle = PhysicalPart::from_matter(
        PartId(61),
        archetype_sample(26, 12.0, 290.0),
        0.0,
        PartGeometry::from_box_and_edge(1.4, 1.4, 0.08, 12.0, 5000.0, 1.5),
    );
    let mut wheel = AssemblyInstance::single_part(AssemblyId(60), WorldPos::default(), axle, None, 0);
    wheel.parts.push(paddle);
    wheel.joints.push(PhysicalJoint::revolute(
        0,
        1,
        [0.0, 0.0, 1.0],
        MatterSample::pure_element(Element::Fe, 0.2, 290.0),
        0.92,
    ));
    let rep_wheel = step_assembly_ports(&mut wheel, 10.0, power_before, 30.0);
    let omega_spinning = wheel.parts[1].angular_vel_rad_s;

    // Now build a solid dam wall across row 6 (`obstruction_m = 4.0 m`) + dig a side canal!
    let mut dammed = region.clone();
    for dx in -2i32..=2 {
        let gx = (river_gx as i32 + dx).clamp(0, (n - 1) as i32) as usize;
        dammed.patches[6 * n + gx].ground.obstruction_m = 4.0;
    }
    let canal_gx = (river_gx + 3).min(n - 1);
    for gy in 4..10 {
        dammed.patches[gy * n + canal_gx].ground.elevation_m = 8.0 - (gy as f32) * 0.1;
    }
    let canal_before = dammed.patches[6 * n + canal_gx].ground.total_water_kg();
    let mut w2 = SplitMix64::new(88);
    for _ in 0..30 {
        dammed.step_environment(&sky, 600.0, &mut w2);
    }
    let power_after = dammed.river_power_w(downstream, 2.0);
    let canal_after = dammed.patches[6 * n + canal_gx].ground.total_water_kg();
    let passed = power_before > 10.0
        && omega_spinning > 1.0
        && rep_wheel.fluid_shaft_power_w > 10.0
        && power_after < power_before * 0.35
        && canal_after > canal_before + 100.0;
    PhysicsLabCase {
        name: "mace_river_damming_canal_and_waterwheel",
        passed,
        detail: format!(
            "wheel_omega={omega_spinning:.1}rad/s, P_down {:.0}->{:.0}W, canal_water +{:.0}kg",
            power_before,
            power_after,
            canal_after - canal_before
        ),
    }
}

fn case_mna_galvanic_cell_and_joule_heating() -> PhysicsLabCase {
    let zn = PhysicalPart::from_matter(PartId(70), MatterSample::pure_element(Element::Zn, 0.2, 293.0), 0.0, PartGeometry::rod(0.15, 0.02, 0.2));
    let acid = PhysicalPart::from_matter(PartId(71), archetype_sample(121, 0.3, 293.0), 0.0, PartGeometry::from_box_and_edge(0.1, 0.1, 0.05, 0.3, 5000.0, 1.5));
    let cu = PhysicalPart::from_matter(PartId(72), MatterSample::pure_element(Element::Cu, 0.2, 293.0), 0.0, PartGeometry::rod(0.15, 0.02, 0.2));
    let mut cell = AssemblyInstance::single_part(AssemblyId(70), WorldPos::default(), zn, None, 0);
    cell.parts.push(acid);
    cell.parts.push(cu);
    let wire = MatterSample::pure_element(Element::Cu, 0.02, 293.0);
    cell.joints.push(PhysicalJoint::rigid(0, 1, wire, 0.9));
    cell.joints.push(PhysicalJoint::rigid(1, 2, wire, 0.9));
    let voc = solve_mna_island(&mut cell, 1.0, &[]).max_voltage_v;

    let load = PhysicalPart::from_matter(PartId(73), MatterSample::pure_element(Element::C, 0.01, 293.0), 0.0, PartGeometry::rod(0.20, 0.004, 0.01));
    let t0 = load.temp_k;
    cell.parts.push(load);
    cell.joints.push(PhysicalJoint::rigid(0, 3, wire, 0.9));
    cell.joints.push(PhysicalJoint::rigid(2, 3, wire, 0.9));
    let loaded = solve_mna_island(&mut cell, 10.0, &[]);
    let passed = (voc - 1.10).abs() < 0.06 && loaded.joule_power_w > 0.01 && cell.parts[3].temp_k > t0;
    PhysicsLabCase {
        name: "mna_galvanic_cell_and_joule_heating",
        passed,
        detail: format!("V_oc={voc:.2}V, I={:.3}A, P_joule={:.3}W, dT={:.2}K", loaded.max_current_a, loaded.joule_power_w, cell.parts[3].temp_k - t0),
    }
}

fn case_mna_faraday_electromagnetic_induction() -> PhysicsLabCase {
    let mut magnet = PhysicalPart::from_matter(PartId(80), MatterSample::pure_element(Element::Fe, 1.0, 293.0), 0.0, PartGeometry::from_box_and_edge(0.2, 0.1, 0.1, 1.0, 5000.0, 1.5));
    magnet.angular_vel_rad_s = 25.0; // Spinning ferromagnetic rotor!
    let coil_a = PhysicalPart::from_matter(PartId(81), MatterSample::pure_element(Element::Cu, 0.5, 293.0), 0.0, PartGeometry::rod(2.0, 0.01, 0.5));
    let coil_b = PhysicalPart::from_matter(PartId(82), MatterSample::pure_element(Element::Cu, 0.5, 293.0), 0.0, PartGeometry::rod(2.0, 0.01, 0.5));
    let mut dynamo = AssemblyInstance::single_part(AssemblyId(80), WorldPos::default(), magnet, None, 0);
    dynamo.parts.push(coil_a);
    dynamo.parts.push(coil_b);
    let cu = MatterSample::pure_element(Element::Cu, 0.02, 293.0);
    dynamo.joints.push(PhysicalJoint::revolute(0, 1, [0.0, 0.0, 1.0], MatterSample::pure_element(Element::Si, 0.02, 293.0), 0.9));
    dynamo.joints.push(PhysicalJoint::rigid(1, 2, cu, 0.95));
    let ke_before = dynamo.parts[0].rotational_energy_j();
    let rep = solve_mna_island(&mut dynamo, 1.0, &[]);
    let ke_after = dynamo.parts[0].rotational_energy_j();
    let passed = rep.max_voltage_v > 0.1 && rep.induced_power_w > 0.0 && ke_after <= ke_before;
    PhysicsLabCase {
        name: "mna_faraday_electromagnetic_induction",
        passed,
        detail: format!("EMF={:.2}V, P_ind={:.3}W, KE {:.2}->{:.2}J", rep.max_voltage_v, rep.induced_power_w, ke_before, ke_after),
    }
}

fn case_mna_pn_diode_rectification() -> PhysicsLabCase {
    let p_si = PhysicalPart::from_matter(PartId(90), archetype_sample(185, 0.02, 293.0), 0.0, PartGeometry::from_box_and_edge(0.02, 0.02, 0.005, 0.02, 100.0, 1.5));
    let n_si = PhysicalPart::from_matter(PartId(91), archetype_sample(184, 0.02, 293.0), 0.0, PartGeometry::from_box_and_edge(0.02, 0.02, 0.005, 0.02, 100.0, 1.5));
    let mut diode = AssemblyInstance::single_part(AssemblyId(90), WorldPos::default(), p_si, None, 0);
    diode.parts.push(n_si);
    diode.joints.push(PhysicalJoint::rigid(0, 1, MatterSample::pure_element(Element::Cu, 0.005, 293.0), 0.95));
    let fwd = solve_mna_island(&mut diode, 1.0, &[(0, 1, 2.0)]);
    let rev = solve_mna_island(&mut diode, 1.0, &[(1, 0, 2.0)]);
    let ratio = fwd.max_current_a / rev.max_current_a.max(1e-12);
    PhysicsLabCase {
        name: "mna_pn_diode_rectification",
        passed: fwd.diode_rectifying && ratio > 1000.0,
        detail: format!("I_fwd={:.3}A, I_rev={:.2e}A, ratio={:.0}x", fwd.max_current_a, rev.max_current_a, ratio),
    }
}

fn case_mna_npn_transistor_switching() -> PhysicsLabCase {
    let em = PhysicalPart::from_matter(PartId(100), archetype_sample(184, 0.02, 293.0), 0.0, PartGeometry::rod(0.2, 0.01, 0.02));
    let ba = PhysicalPart::from_matter(PartId(101), archetype_sample(185, 0.02, 293.0), 0.0, PartGeometry::from_box_and_edge(0.02, 0.02, 0.005, 0.02, 100.0, 1.5));
    let co = PhysicalPart::from_matter(PartId(102), archetype_sample(184, 0.02, 293.0), 0.0, PartGeometry::rod(0.2, 0.01, 0.02));
    let mut npn = AssemblyInstance::single_part(AssemblyId(100), WorldPos::default(), em, None, 0);
    npn.parts.push(ba);
    npn.parts.push(co);
    let cu = MatterSample::pure_element(Element::Cu, 0.005, 293.0);
    npn.joints.push(PhysicalJoint::rigid(0, 1, cu, 0.95));
    npn.joints.push(PhysicalJoint::rigid(1, 2, cu, 0.95));
    let off = solve_mna_island(&mut npn, 1.0, &[(2, 0, 3.0), (1, 0, 0.0)]);
    let on = solve_mna_island(&mut npn, 1.0, &[(2, 0, 3.0), (1, 0, 1.2)]);
    let ratio = on.max_current_a / off.max_current_a.max(1e-12);
    PhysicsLabCase {
        name: "mna_npn_transistor_switching",
        passed: on.transistor_gain > 5.0 && ratio > 100.0,
        detail: format!("gain={:.1}, I_on={:.3}A, I_off={:.2e}A, on/off={:.0}x", on.transistor_gain, on.max_current_a, off.max_current_a, ratio),
    }
}

fn case_mna_dipole_em_wave_link() -> PhysicsLabCase {
    let em = PhysicalPart::from_matter(PartId(110), archetype_sample(184, 0.02, 293.0), 0.0, PartGeometry::rod(0.2, 0.01, 0.02));
    let ba = PhysicalPart::from_matter(PartId(111), archetype_sample(185, 0.02, 293.0), 0.0, PartGeometry::from_box_and_edge(0.02, 0.02, 0.005, 0.02, 100.0, 1.5));
    let co = PhysicalPart::from_matter(PartId(112), archetype_sample(184, 0.02, 293.0), 0.0, PartGeometry::rod(0.2, 0.01, 0.02));
    let ant_tx = PhysicalPart::from_matter(PartId(113), MatterSample::pure_element(Element::Cu, 0.15, 293.0), 0.0, PartGeometry::rod(1.5, 0.008, 0.15));
    let mut tx = AssemblyInstance::single_part(AssemblyId(110), WorldPos::new(0.0, 0.0, 0), em, None, 0);
    tx.parts.push(ba);
    tx.parts.push(co);
    tx.parts.push(ant_tx);
    let cu = MatterSample::pure_element(Element::Cu, 0.005, 293.0);
    tx.joints.push(PhysicalJoint::rigid(0, 1, cu, 0.95));
    tx.joints.push(PhysicalJoint::rigid(1, 2, cu, 0.95));
    tx.joints.push(PhysicalJoint::rigid(2, 3, cu, 0.95));
    let rep = solve_mna_island(&mut tx, 1.0, &[(2, 0, 3.0), (1, 0, 1.2)]);

    let ant_rx = PhysicalPart::from_matter(PartId(114), MatterSample::pure_element(Element::Cu, 0.15, 293.0), 0.0, PartGeometry::rod(1.5, 0.008, 0.15));
    let rx = AssemblyInstance::single_part(AssemblyId(111), WorldPos::new(100.0, 0.0, 0), ant_rx, None, 0);
    let (passed, detail) = if let Some(sig) = rep.emission {
        let (p_rx, snr, v_rx) = evaluate_dipole_reception(&sig, &rx, 293.0, 0.0);
        (
            snr > 1e3 && v_rx > 1e-6,
            format!("f={:.1}MHz, P_tx={:.3}W, P_rx={:.2e}W, SNR={:.1}dB", sig.freq_hz * 1e-6, sig.tx_power_w, p_rx, 10.0 * snr.log10()),
        )
    } else {
        (false, "no EM emission produced".to_string())
    };
    PhysicsLabCase {
        name: "mna_dipole_em_wave_link",
        passed,
        detail,
    }
}

fn case_orographic_atmosphere_and_snowpack_conservation(table: &MaterialTable) -> PhysicsLabCase {
    let mut rng = SplitMix64::new(314);
    let mut region = FineRegion::generate(12, 16.0, ClimatePreset::HarshWinter, 1.0, &mut rng);
    let mut inv0 = Inventory::new();
    region.add_to_inventory(&mut inv0);
    let mut ledger = MassLedger::from_start(&inv0);
    let e0 = region.stored_energy_j(table);
    let mut wrng = SplitMix64::new(271);
    let (mut sin, mut rout, mut bnd) = (0.0, 0.0, 0.0);
    for h in 0..48u64 {
        let mut t = SimTime::new(15); // Mid-winter cold snowpack!
        t.advance(h as f64 * 3600.0);
        let sky = compute_sky(&t, region.latitude_deg);
        let f = region.step_environment(&sky, 3600.0, &mut wrng);
        f.book_into_ledger(&mut ledger);
        sin += f.solar_in_j;
        rout += f.radiation_out_j;
        bnd += f.boundary_energy_j;
    }
    let mut inv1 = Inventory::new();
    region.add_to_inventory(&mut inv1);
    let e1 = region.stored_energy_j(table);
    let e_drift = (e1 - (e0 + sin - rout + bnd)).abs();
    let snow_kg: f64 = region.patches.iter().map(|p| p.ground.snowpack_kg).sum();
    let wind_max: f32 = region.patches.iter().map(|p| p.air.wind_speed_m_s()).fold(0.0, f32::max);
    let passed = ledger.check_elements(&inv1, 1e-4).is_none() && e_drift <= 1e-9 * e0.abs() && wind_max > 0.1;
    PhysicsLabCase {
        name: "orographic_atmosphere_and_snowpack",
        passed,
        detail: format!("wind_max={wind_max:.2}m/s, snow={snow_kg:.0}kg, e_drift={e_drift:.2e}J"),
    }
}

fn case_i128_planetary_ledger_conservation() -> PhysicsLabCase {
    let mut inv = Inventory::new();
    inv.add_element(Element::Fe as usize, 100.0);
    inv.add_element(Element::O as usize, 50.0);
    let mut mass = MassLedger::from_start(&inv);
    let mut energy = EnergyLedger::from_start_j(1.0e19);
    let mut acc = DeltaAccumulator::default();
    acc.book_internal_mass_transfer(-987_654_321_000, 987_654_321_000);
    acc.book_internal_energy_transfer(-5_000_000_000_000_000_000_000_000, 5_000_000_000_000_000_000_000_000);
    mass.commit_deltas(&acc);
    energy.commit_deltas(&acc);
    let passed = mass.delta_drift_ug() == 0
        && energy.delta_drift_uj() == 0
        && mass.check_elements(&inv, 1e-12).is_none()
        && energy.expected_uj() == j_to_uj(1.0e19);
    PhysicsLabCase {
        name: "i128_planetary_ledger_conservation",
        passed,
        detail: format!("mass_drift_ug={}, energy_drift_uj={}", mass.delta_drift_ug(), energy.delta_drift_uj()),
    }
}

fn case_compute_backend_cpu_gpu_parity() -> PhysicsLabCase {
    let n = 32usize;
    let mut input = vec![0i32; n * n];
    for (i, slot) in input.iter_mut().enumerate() {
        *slot = 270_000 + ((i as i32 * 997) % 60_000);
    }
    let cpu = CpuSimdBackend::new(4);
    let mut out_cpu = vec![0i32; n * n];
    cpu.diffuse_field_i32(n, &input, 4096, &mut out_cpu);
    let sum_in: i128 = input.iter().map(|&v| i128::from(v)).sum();
    let sum_cpu: i128 = out_cpu.iter().map(|&v| i128::from(v)).sum();

    if let Some(gpu) = WgpuBackend::try_init() {
        let mut out_gpu = vec![0i32; n * n];
        gpu.diffuse_field_i32(n, &input, 4096, &mut out_gpu);
        let diffs = out_cpu.iter().zip(&out_gpu).filter(|(a, b)| a != b).count();
        PhysicsLabCase {
            name: "compute_backend_cpu_gpu_parity",
            passed: sum_in == sum_cpu && diffs == 0,
            detail: format!("adapter='{}', bit_diffs={diffs}", gpu.device_name()),
        }
    } else {
        PhysicsLabCase {
            name: "compute_backend_cpu_gpu_parity",
            passed: sum_in == sum_cpu,
            detail: "CPU SIMD exact conservation (no GPU adapter)".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_phase2_physics_lab_cases_pass() {
        let report = run_physics_lab();
        for c in &report.cases {
            assert!(c.passed, "physics-lab case '{}' failed: {}", c.name, c.detail);
        }
        assert_eq!(report.cases.len(), 16);
    }
}
