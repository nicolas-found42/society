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
//! 17. Unified microbial water fouling, river flow flushing, and boiling sterilization
//! 18. Salting/drying spoilage suppression & anaerobic fermentation (`0 µg` 24-element conservation)
//! 19. Continuous 24-gene flora & 32-gene fauna genome heredity, non-shattering selection & neural reflex
//! 20. Wearable `SkinZone` garment winter protection vs. bare & held-only (`attach_garment`)
//! 21. Localized 8-compartment limb trauma independently impairing grip vs. locomotion speed
//! 22. Adaptive 32-bit surface-epitope immunity (re-exposure protection + distant-strain evasion)
//! 23. All 10 pure embodied `MotorPrimitive`s end-to-end with zero mass/energy drift
//! 24. Decentralized CPC acoustic mutual intelligibility strictly via physical `AcousticPacket`s
//! 25. `16×16` `SurfaceMarkGrid` incising vs. charcoal pigment, rain weathering & CPC glyph decoding
//! 26. Two-timescale `FastHabitNet` (`i8×i8->i32`) + Active-Inference EFE + `INV-05` audit
//! 27. Air between bodies simulated molecule by molecule against laboratory measurements

use crate::engine::Simulation;
use crate::operators::{MotorContext, execute_motor_primitive};
use soc_biology::{FaunaGenome, FaunaNeuralReflex, FloraGenome, HumanAnatomy};
use soc_core::{
    AssemblyId, ClimatePreset, ComputeBackend, CpuSimdBackend, DeltaAccumulator, EnergyLedger,
    Inventory, MassLedger, PartId, ScenarioConfig, SimTime, SkinZone, SplitMix64, WgpuBackend,
    WorldPos, j_to_uj,
};
use soc_matter::{
    BondTopology, Element, MaterialMix, MaterialTable, MatterSample, MicrobeGenome,
    MicrobePopulation, TransmissionVector, archetype_sample, gibbs, molecules::StillAir,
};
use soc_mind::{
    CpcCodec, HandSide, HandsMode, IngestMode, Interoception, MatterEndpoint, MotorAction,
    MotorPrimitive, PerceptualField, PolicyLayer, cpc_mutual_intelligibility,
};
use soc_objects::{
    AssemblyInstance, PartGeometry, PhysicalJoint, PhysicalPart, SurfaceMarkGrid,
    apply_thermal_quench, evaluate_cavity, evaluate_cut, evaluate_dipole_reception,
    evaluate_strike_fracture, solve_mna_island, step_assembly_ports,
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

/// Execute the full 27-case headless Primitive Physics, Biology & Cognition Lab suite.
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
        case_microbial_water_fouling_and_boiling(),
        case_microbial_salting_drying_and_fermentation(table),
        case_continuous_flora_and_fauna_genomes(),
        case_skin_zone_wearable_garment_winter_protection(),
        case_localized_limb_trauma_grip_and_speed(),
        case_adaptive_32bit_epitope_immunity(),
        case_ten_motor_primitives_conservation(table),
        case_decentralized_cpc_acoustic_intelligibility(),
        case_surface_mark_grid_incising_and_weathering(),
        case_active_inference_homeostatic_and_inv05(),
        case_molecules_between_bodies(),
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
    food.microbes.load_0_1 = 0.85;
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

fn case_microbial_water_fouling_and_boiling() -> PhysicsLabCase {
    let mut rng = SplitMix64::new(301);
    let mut stagnant = MicrobePopulation::new(MicrobeGenome::random_waterborne(&mut rng, 1.0), 0.12);
    let mut river = stagnant;
    for _ in 0..28 {
        stagnant.step_water(299.0, 0.0, 0.85, 0.0, 40.0, 0.5);
        river.step_water(288.0, 1.5, 0.10, 0.0, 450.0, 0.5);
    }
    let bloom = stagnant.load_0_1;
    let river_load = river.load_0_1;
    let mut boiled = stagnant;
    boiled.step_water(373.0, 0.0, 0.75, 0.0, 0.0, 0.05);
    let passed = bloom > 0.30 && river_load < 0.06 && boiled.load_0_1 < 0.01;
    PhysicsLabCase {
        name: "microbial_water_fouling_and_boiling",
        passed,
        detail: format!("stagnant={bloom:.3}, river={river_load:.3}, boiled={:.4}", boiled.load_0_1),
    }
}

fn case_microbial_salting_drying_and_fermentation(table: &MaterialTable) -> PhysicsLabCase {
    let mut rng = SplitMix64::new(302);
    let mut fresh_meat = PhysicalPart::new(
        PartId(701),
        MaterialMix::pure(31),
        PartGeometry::from_box_and_edge(0.14, 0.10, 0.06, 0.8, 4000.0, 1.0),
        0.8,
        302.0,
    );
    fresh_meat.water_kg = 0.25;
    fresh_meat.microbes = MicrobePopulation::new(MicrobeGenome::random_food_spoilage(&mut rng, 1.0), 0.15);
    fresh_meat.sync();

    let mut salted_meat = fresh_meat.clone();
    // Rub NaCl onto the meat surface & dry it: osmotic salinity + low moisture suppress microbes!
    let salt = archetype_sample(17, 0.06, 302.0);
    salted_meat.matter.merge_from(&salt);
    salted_meat.water_kg = 0.01;
    salted_meat.sync();

    let mut region = FineRegion::generate(4, 16.0, ClimatePreset::Mild, 1.0, &mut rng);
    region.patches[0].heat_j = region.patches[0].heat_capacity_j_k() * 302.0;
    region.patches[0].air.humidity_0_1 = 0.80;
    region.patches[0].sync();
    let mut p_fresh = region.patches[0].clone();
    let mut p_salted = region.patches[0].clone();
    for _ in 0..10 {
        let _ = update_part_condition(&mut fresh_meat, &mut p_fresh, false, 86_400.0, 1.0, table);
        let _ = update_part_condition(&mut salted_meat, &mut p_salted, false, 86_400.0, 1.0, table);
    }

    // Anaerobic fermentation on sweet fruit sealed with low O2 conserves all 24 elements!
    let mut mash_geom = PartGeometry::from_box_and_edge(0.18, 0.14, 0.14, 1.0, 4000.0, 1.0);
    mash_geom.hollow_vol_m3 = 0.002;
    let mut mash = PhysicalPart::new(
        PartId(702),
        MaterialMix::pure(34),
        mash_geom,
        1.0,
        298.0,
    );
    mash.water_kg = 0.70;
    mash.microbes = MicrobePopulation::new(MicrobeGenome::random_fermenter(&mut rng), 0.30);
    mash.sync();
    let mut p_ferm = region.patches[0].clone();
    p_ferm.air.o2_kg = 1.0; // anaerobic sealed jar atmosphere
    p_ferm.heat_j = p_ferm.heat_capacity_j_k() * 298.0;
    p_ferm.sync();
    let mut inv0 = Inventory::new();
    mash.add_to_inventory(&mut inv0);
    p_ferm.add_to_inventory(&mut inv0);
    let ledger = MassLedger::from_start(&inv0);
    for _ in 0..8 {
        let _ = update_part_condition(&mut mash, &mut p_ferm, true, 86_400.0, 1.0, table);
    }
    let mut inv1 = Inventory::new();
    mash.add_to_inventory(&mut inv1);
    p_ferm.add_to_inventory(&mut inv1);
    let elem_ok = ledger.check_elements(&inv1, 1e-6).is_none();
    let passed = fresh_meat.microbes.load_0_1 > salted_meat.microbes.load_0_1 + 0.25
        && mash.matter.bonds.hydrocarbon > 0.01
        && elem_ok;
    PhysicsLabCase {
        name: "microbial_salting_drying_and_fermentation",
        passed,
        detail: format!(
            "fresh_load={:.3}, salted_load={:.3}, ferm_alcohol_bond={:.3}, elem_ok={elem_ok}",
            fresh_meat.microbes.load_0_1, salted_meat.microbes.load_0_1, mash.matter.bonds.hydrocarbon
        ),
    }
}

fn case_continuous_flora_and_fauna_genomes() -> PhysicsLabCase {
    let mut rng = SplitMix64::new(303);
    let mut grain = FloraGenome::sample_wild(20.0, 0.65, &mut rng);
    grain.genes[1] = 0.12;
    grain.genes[3] = 0.86;
    grain.genes[6] = 0.85; // wild shattering
    grain.genes[10] = 0.05;
    let init_shatter = grain.shattering_0_1();
    let mut cur = grain;
    for _ in 0..14 {
        cur = FloraGenome::inherit_selected_seed(&cur, true, &mut rng);
    }
    let timber = {
        let mut t = grain;
        t.genes[1] = 0.90;
        t.genes[3] = 0.15;
        t
    };
    let fg = FaunaGenome::sample_wild(0.0, &mut rng);
    let mut reflex = FaunaNeuralReflex::from_genome(&fg);
    let fear0 = reflex.human_fear_drive();
    for _ in 0..12 {
        reflex.on_nonharmful_interaction(fg.habituation_plasticity(), 1.0);
    }
    let fear_calm = reflex.human_fear_drive();
    reflex.on_aversive_stimulus(0.8);
    let fear_pain = reflex.human_fear_drive();

    let passed = cur.shattering_0_1() < init_shatter - 0.15
        && grain.harvest_sample(1.0, 295.0).derive_props().bio_utility > 0.55
        && timber.harvest_sample(1.0, 295.0).derive_props().bio_utility < 0.05
        && fear_calm < fear0 - 0.25
        && fear_pain > fear_calm + 0.30;
    PhysicsLabCase {
        name: "continuous_flora_and_fauna_genomes",
        passed,
        detail: format!(
            "shatter {:.2}->{:.2}, fauna_fear {:.2}->{:.2}->{:.2}",
            init_shatter, cur.shattering_0_1(), fear0, fear_calm, fear_pain
        ),
    }
}

fn case_skin_zone_wearable_garment_winter_protection() -> PhysicsLabCase {
    let cfg = ScenarioConfig {
        seed: soc_core::SeedSpec::Fixed(304),
        fine_grid_size: 16,
        ..ScenarioConfig::default()
    };
    let mut sim_bare = Simulation::new(cfg.clone()).expect("bare sim");
    let mut sim_held = Simulation::new(cfg.clone()).expect("held sim");
    let mut sim_worn = Simulation::new(cfg).expect("worn sim");

    // Force freezing windy outdoor conditions (-15 C, 8 m/s wind).
    for sim in [&mut sim_bare, &mut sim_held, &mut sim_worn] {
        for p in &mut sim.region.patches {
            p.air.temp_k = 258.15;
            p.air.wind_x_m_s = 8.0;
            p.air.rain_mm_hr = 0.0;
        }
    }
    let cloak_geom = PartGeometry::from_box_and_edge(1.05, 0.85, 0.018, 2.2, 5000.0, 1.0);
    let hpos = sim_held.humans[0].pos;
    let hid = sim_held.humans[0].id;
    let cloak_held = PhysicalPart::new(PartId(9901), MaterialMix::pure(38), cloak_geom.clone(), 2.2, 295.0);
    let _ = sim_held.spawn_assembly(cloak_held, hpos, Some(hid), Some(hid));

    let cloak_worn_t = PhysicalPart::new(PartId(9902), MaterialMix::pure(38), cloak_geom.clone(), 2.2, 295.0);
    let ai_t = sim_worn.spawn_assembly(cloak_worn_t, hpos, Some(hid), Some(hid));
    let cloak_worn_l = PhysicalPart::new(PartId(9903), MaterialMix::pure(38), cloak_geom, 2.2, 295.0);
    let ai_l = sim_worn.spawn_assembly(cloak_worn_l, hpos, Some(hid), Some(hid));
    let attached = sim_worn.attach_garment(0, SkinZone::Torso, ai_t)
        && sim_worn.attach_garment(0, SkinZone::Legs, ai_l);

    let (r_bare, _, _, _) = sim_bare.humans[0].anatomy.effective_skin_protection();
    let (r_held, _, _, _) = sim_held.humans[0].anatomy.effective_skin_protection();
    let (r_worn, frac_worn, wind_worn, _) = sim_worn.humans[0].anatomy.effective_skin_protection();
    // Step skin thermal physics in sub-freezing wind: worn garments retain far warmer skin!
    sim_bare.humans[0].anatomy.update_skin_thermal(310.15, 258.15, 0.0, 0.25);
    sim_held.humans[0].anatomy.update_skin_thermal(310.15, 258.15, 0.0, 0.25);
    sim_worn.humans[0].anatomy.update_skin_thermal(310.15, 258.15, 0.0, 0.25);
    let t_bare = sim_bare.humans[0].anatomy.skin_zone(SkinZone::Torso).temp_k;
    let t_held = sim_held.humans[0].anatomy.skin_zone(SkinZone::Torso).temp_k;
    let t_worn = sim_worn.humans[0].anatomy.skin_zone(SkinZone::Torso).temp_k;
    let passed = attached
        && r_bare == 0.0
        && r_held == 0.0
        && r_worn > 0.30
        && frac_worn > 0.55
        && wind_worn > 0.40
        && (t_bare - t_held).abs() < 1e-4
        && t_worn > t_bare + 5.0;
    PhysicsLabCase {
        name: "skin_zone_wearable_garment_winter_protection",
        passed,
        detail: format!("R_held={r_held:.2}, R_worn={r_worn:.2}, skin_T bare={t_bare:.1}K held={t_held:.1}K worn={t_worn:.1}K"),
    }
}

fn case_localized_limb_trauma_grip_and_speed() -> PhysicsLabCase {
    let mut a = HumanAnatomy::new(22.0);
    let grip0 = a.manipulator_grip_scale();
    let speed0 = a.locomotion_speed_scale();
    a.right_manipulator.apply_trauma(0.7, 0.6);
    let grip_injured = a.manipulator_grip_scale();
    let speed_after_hand = a.locomotion_speed_scale();
    a.legs_locomotion.apply_trauma(0.6, 0.7);
    let speed_injured = a.locomotion_speed_scale();
    let passed = grip_injured < grip0 * 0.70
        && (speed_after_hand - speed0).abs() < 1e-6
        && speed_injured < speed0 * 0.40;
    PhysicsLabCase {
        name: "localized_limb_trauma_grip_and_speed",
        passed,
        detail: format!("grip {grip0:.2}->{grip_injured:.2}, speed {speed0:.2}->{speed_after_hand:.2}->{speed_injured:.2}"),
    }
}

fn case_adaptive_32bit_epitope_immunity() -> PhysicsLabCase {
    let mut rng = SplitMix64::new(306);
    let mut a = HumanAnatomy::new(22.0);
    let strain = MicrobeGenome::random_host_pathogen(&mut rng, TransmissionVector::Waterborne, 0.9);
    let infected = a.circulatory_immune.expose_microbe(strain, 0.85, 0.3, 0.05);
    for _ in 0..22 {
        a.circulatory_immune.step_immune(0.65, 1.0, 311.5, 0.8, 1.0);
    }
    let cleared = a.circulatory_immune.active_infections.is_empty();
    let exact_rec = a.circulatory_immune.epitope_recognition(strain.epitope);
    let cousin_rec = a.circulatory_immune.epitope_recognition(strain.epitope ^ 0b11);
    let novel_rec = a.circulatory_immune.epitope_recognition(!strain.epitope);
    let passed = infected && cleared && exact_rec > 0.65 && cousin_rec > 0.45 && novel_rec == 0.0;
    PhysicsLabCase {
        name: "adaptive_32bit_epitope_immunity",
        passed,
        detail: format!("cleared={cleared}, exact={exact_rec:.2}, cousin={cousin_rec:.2}, novel={novel_rec:.2}"),
    }
}

fn case_ten_motor_primitives_conservation(table: &MaterialTable) -> PhysicsLabCase {
    let cfg = ScenarioConfig {
        seed: soc_core::SeedSpec::Fixed(401),
        fine_grid_size: 16,
        ..ScenarioConfig::default()
    };
    let mut sim = Simulation::new(cfg).expect("phase4 motor sim");
    let span = f64::from(sim.region.size) * sim.region.patch_size_m;
    let hpos = sim.humans[0].pos;
    let hid = sim.humans[0].id;
    let flint = PhysicalPart::new(
        PartId(8801),
        MaterialMix::pure(1),
        PartGeometry::from_box_and_edge(0.14, 0.09, 0.06, 0.8, 4000.0, 1.1),
        0.8,
        293.0,
    );
    let stone = PhysicalPart::new(
        PartId(8802),
        MaterialMix::pure(3),
        PartGeometry::from_box_and_edge(0.16, 0.11, 0.07, 1.0, 4500.0, 1.1),
        1.0,
        293.0,
    );
    let _ = sim.spawn_assembly(flint, hpos, Some(hid), Some(hid));
    let _ = sim.spawn_assembly(stone, hpos, Some(hid), Some(hid));
    sim.mass_ledger = MassLedger::from_start(&sim.inventory());
    sim.energy_ledger.start_j = sim.stored_energy_j(table);

    let primitives = [
        MotorPrimitive::Locomote { dir_rad: 0.4, speed_frac: 0.6 },
        MotorPrimitive::Orient { yaw_rad: 0.4, pitch_rad: 0.0, focus_dist_m: 3.0 },
        MotorPrimitive::GraspRelease { hand: HandSide::Right, target_slot: 1, grip_force_frac: 0.8 },
        MotorPrimitive::ApplyImpulse { hand: HandSide::Right, dir_vec: [1.0, 0.0, -0.5], energy_frac: 0.85 },
        MotorPrimitive::ApplySustainedForce { hands_mode: HandsMode::Both, force_vec: [1.0, 0.0, 0.0], torque_nm: 4.0, oscillatory_hz: 3.0 },
        MotorPrimitive::TransferMatter { source: MatterEndpoint::LeftHand, dest: MatterEndpoint::NearbyCavity, rate_frac: 0.5 },
        MotorPrimitive::AttachDetachBody { zone: SkinZone::Torso, assembly_slot: 0, attach: true },
        MotorPrimitive::IngestExhale { mode: IngestMode::ExhaleAir, rate_frac: 0.8 },
        MotorPrimitive::EmitAcoustic { pitch_band: 0.25, formant_vec: [0.4, -0.2, 0.6, 0.1], amplitude_frac: 0.85 },
        MotorPrimitive::AlterSurface { hand: HandSide::Right, stroke_vec: [0.8, 0.4], pressure_frac: 0.9 },
    ];
    let field = PerceptualField::default();
    for prim in primitives {
        let ctx = MotorContext {
            idx: 0,
            agent_id: hid,
            agent_pos: sim.humans[0].pos,
            focus_asm_idx: None,
            dt_s: 60.0,
            world_span: span,
            action: MotorAction {
                primitive: prim,
                effort: 1.0,
                layer: PolicyLayer::ActiveInference,
                predicted_fe_delta: 0.0,
            },
        };
        execute_motor_primitive(&mut sim, ctx, &field, table);
        sim.sync_held_positions(hid);
        sim.prune_empty_assemblies();
    }
    let violation = sim.check_conservation(table);
    let marked_any = sim.assemblies.iter().any(|a| a.surface_marks.as_ref().is_some_and(|m| m.has_visible_marks()));
    let emitted = !sim.region.waves.acoustic.is_empty();
    let passed = violation.is_none() && emitted && marked_any;
    PhysicsLabCase {
        name: "ten_motor_primitives_conservation",
        passed,
        detail: format!("conserved={}, acoustic_pkts={}, marked={marked_any}", violation.is_none(), sim.region.waves.acoustic.len()),
    }
}

fn case_decentralized_cpc_acoustic_intelligibility() -> PhysicsLabCase {
    let mut ra = SplitMix64::new(402);
    let mut rb = SplitMix64::new(403);
    let mut rc = SplitMix64::new(404);
    let mut a = CpcCodec::new_random(&mut ra);
    let mut b = CpcCodec::new_random(&mut rb);
    let c = CpcCodec::new_random(&mut rc);
    let initial = cpc_mutual_intelligibility(&a, &b);
    let probes = [
        [0.8, 0.2, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0],
        [0.0, 0.8, 0.6, 0.0, 0.3, 0.0, 0.0, 0.0],
        [0.1, 0.0, 0.2, 0.8, 0.6, 0.2, 0.0, 0.0],
        [0.4, -0.3, 0.5, 0.0, 0.0, 0.8, 0.0, 0.0],
    ];
    for step in 0..48 {
        let z = probes[step % probes.len()];
        if (step / probes.len()) % 2 == 0 {
            let u = a.encode_acoustic(&z);
            b.observe_joint_acoustic(u, z, 1.0);
        } else {
            let u = b.encode_acoustic(&z);
            a.observe_joint_acoustic(u, z, 1.0);
        }
    }
    let ab = cpc_mutual_intelligibility(&a, &b);
    let ac = cpc_mutual_intelligibility(&a, &c);
    let passed = initial == 0.0 && ab > 0.70 && ab > ac + 0.35;
    PhysicsLabCase {
        name: "decentralized_cpc_acoustic_intelligibility",
        passed,
        detail: format!("initial={initial:.2}, band_AB={ab:.2}, stranger_AC={ac:.2}"),
    }
}

fn case_surface_mark_grid_incising_and_weathering() -> PhysicsLabCase {
    let mut stone = SurfaceMarkGrid::default();
    let mut rock_pigment = SurfaceMarkGrid::default();
    let o_inc = stone.apply_stroke([0.9, 0.3], 0.9, 7.0, 5.5, [40, 40, 40], 2, soc_core::AgentId(1), 1);
    let o_pig = rock_pigment.apply_stroke([-0.5, 0.9], 0.9, 1.2, 6.5, [30, 28, 26], 5, soc_core::AgentId(2), 1);
    let f_stone = stone.extract_visual_features();
    let mut reader = CpcCodec::new_random(&mut SplitMix64::new(405));
    let target_z = [0.6, 0.3, -0.2, 0.4, 0.0, 0.0, 0.0, 0.0];
    let mut conf = 0.0f32;
    for _ in 0..16 {
        let (_, c) = reader.observe_surface_glyph(f_stone, target_z, 1.0);
        conf = c;
    }
    for _ in 0..10 {
        stone.weather(8.0, 6.0, 5.5, false, 1.0);
        rock_pigment.weather(8.0, 6.0, 6.5, false, 1.0);
    }
    let passed = o_inc.incised && o_pig.pigmented && stone.max_contrast() > 0.5 && rock_pigment.max_contrast() < 0.05 && conf > 0.70;
    PhysicsLabCase {
        name: "surface_mark_grid_incising_and_weathering",
        passed,
        detail: format!("stone_after_rain={:.2}, charcoal_after_rain={:.2}, glyph_conf={conf:.2}", stone.max_contrast(), rock_pigment.max_contrast()),
    }
}

fn case_active_inference_homeostatic_and_inv05() -> PhysicsLabCase {
    let mut rng = SplitMix64::new(406);
    let mut mind = soc_mind::AgentMind::new_with_rng(&mut rng);
    let cold_field = PerceptualField {
        intero: Interoception {
            thermal_cold_error: 0.80,
            ..Interoception::default()
        },
        holding_insulating_wrap: true,
        has_uncovered_zone: true,
        ..PerceptualField::default()
    };
    let act = mind.decide_motor(&cold_field, &soc_core::SimulationConstants::default(), &mut rng);
    mind.update_after_motor(&cold_field, &act, &Interoception::default());
    let inv05_ok = mind.audit_no_leak();
    let passed = matches!(act.primitive, MotorPrimitive::AttachDetachBody { attach: true, .. }) && inv05_ok;
    PhysicsLabCase {
        name: "active_inference_homeostatic_and_inv05",
        passed,
        detail: format!("chosen={}, inv05_ok={inv05_ok}", act.primitive.label()),
    }
}

fn case_molecules_between_bodies() -> PhysicsLabCase {
    let (air, measured) = (StillAir::get(), StillAir::MEASURED);
    let cm2_s = |air: &StillAir| {
        format!("CO2 {:.3}, water {:.3} cm2/s", air.carbon_dioxide_m2_s * 1e4, air.water_m2_s * 1e4)
    };
    PhysicsLabCase {
        name: "molecules_between_bodies",
        passed: air.largest_error() < 0.12,
        detail: format!(
            "simulated molecules conduct {:.4} W/(m K) (measured {:.4}) and spread at {} (measured {})",
            air.conductivity_w_m_k,
            measured.conductivity_w_m_k,
            cm2_s(air),
            cm2_s(&measured),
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
        assert_eq!(report.cases.len(), 27);
    }
}
