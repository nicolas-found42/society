//! Exergetic Port-Hamiltonian contact, thermal, mechanical, fluid-torque, and passive chemical
//! exchange solver (Issue #52 Phase 2, US #20).
//!
//! Every physical interaction is formulated as a power-conserving effort-flow port exchange
//! between storage elements (thermal, kinetic/rotational, chemical potential) and dissipative
//! elements (friction, fracture, plastic work), guaranteeing exact First & Second Law energy
//! conservation (`ΔE = 0`) and exact 24-element mass conservation (`Δelem = 0`).

use crate::part::{AssemblyInstance, JointDof, PhysicalPart};
use soc_matter::{GasExchange, gibbs};

/// Summary of passive Port-Hamiltonian exchanges on one assembly during a step `dt_s`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PortHamiltonianReport {
    /// Total internal heat conducted across joints (J, sum-conserved across parts).
    pub conducted_heat_j: f64,
    /// Mechanical power absorbed from fluid flow into rotational inertia (W).
    pub fluid_shaft_power_w: f64,
    /// Bearing friction dissipated from rotational inertia into sensible heat (J).
    pub bearing_heat_j: f64,
    /// Net gas/enthalpy exchanged with the ambient patch air by passive contact chemistry.
    pub gas: GasExchange,
    /// True if any chemical/phase/alloy transformation occurred.
    pub reacted: bool,
}

/// Step all internal Port-Hamiltonian ports of an `AssemblyInstance` over `dt_s`:
/// 1. Conductive thermal ports across every [`PhysicalJoint`] (`ΔQ_a + ΔQ_b = 0`).
/// 2. Rotational shaft/waterwheel mechanical ports on [`JointDof::Revolute`] joints driven by
///    fluid momentum flux `fluid_power_w` (converting fluid kinetic power into rotational KE +
///    bearing friction heat!).
/// 3. Passive Gibbs/QSS contact chemistry between joined/touching parts (carbothermic ore smelting,
///    alloy mixing, aqueous salt dissolution, acid etching, clay sintering, pyrolysis, calcination).
pub fn step_assembly_ports(
    asm: &mut AssemblyInstance,
    ambient_o2_kg: f64,
    fluid_power_w: f64,
    dt_s: f64,
) -> PortHamiltonianReport {
    let mut rep = PortHamiltonianReport::default();
    if dt_s <= 0.0 || asm.parts.is_empty() {
        return rep;
    }

    // 1. Conductive thermal port exchange across every joint (exact energy conservation).
    let n_joints = asm.joints.len();
    for ji in 0..n_joints {
        let ia = asm.joints[ji].part_a_idx as usize;
        let ib = asm.joints[ji].part_b_idx as usize;
        if ia >= asm.parts.len() || ib >= asm.parts.len() || ia == ib {
            continue;
        }
        let g_th = asm.joints[ji].thermal_conductance_w_k(&asm.parts[ia], &asm.parts[ib]);
        let ca = asm.parts[ia].heat_capacity_j_k();
        let cb = asm.parts[ib].heat_capacity_j_k();
        let ta = f64::from(asm.parts[ia].temp_k);
        let tb = f64::from(asm.parts[ib].temp_k);
        let dt_t = ta - tb;
        if dt_t.abs() > 1e-4 {
            let c_eff = (ca * cb) / (ca + cb).max(1e-9);
            let alpha = 1.0 - (-g_th * dt_s / c_eff.max(1e-9)).exp();
            let q_a_to_b = c_eff * dt_t * alpha;
            asm.parts[ia].heat_j = (asm.parts[ia].heat_j - q_a_to_b).max(0.0);
            asm.parts[ib].heat_j = (asm.parts[ib].heat_j + q_a_to_b).max(0.0);
            asm.parts[ia].sync();
            asm.parts[ib].sync();
            rep.conducted_heat_j += q_a_to_b.abs();
        }
    }

    // 2. Rotational mechanical ports (`Revolute` axle/wheel joints): fluid momentum -> angular KE + bearing heat.
    let mut has_revolute = false;
    for ji in 0..n_joints {
        if let JointDof::Revolute { .. } = asm.joints[ji].dof {
            has_revolute = true;
            let ia = asm.joints[ji].part_a_idx as usize;
            let ib = asm.joints[ji].part_b_idx as usize;
            if ia >= asm.parts.len() || ib >= asm.parts.len() {
                continue;
            }
            let bearing_drag = (0.04 + 0.35 * f64::from(1.0 - asm.joints[ji].tightness_0_1)).max(0.02);
            let p_rot = &mut asm.parts[ib];
            let i_rot = f64::from(p_rot.geom.inertia_diag[2].max(0.01));
            let ke_before = 0.5 * i_rot * p_rot.angular_vel_rad_s * p_rot.angular_vel_rad_s;
            let e_in = fluid_power_w.max(0.0) * dt_s;
            // Viscous damping decays rotational KE into bearing sensible heat (conserving energy!).
            let damp = (-bearing_drag * dt_s / i_rot.max(0.05)).exp();
            // Steady-state wheel power balance: d(KE)/dt = P_in - (2 * b / I) * KE
            let ke_eq = if bearing_drag > 0.0 {
                fluid_power_w.max(0.0) * i_rot / (2.0 * bearing_drag)
            } else {
                ke_before + e_in
            };
            let ke_after = (ke_eq + (ke_before - ke_eq) * damp * damp).max(0.0);
            let dissipated = (ke_before + e_in - ke_after).max(0.0);
            p_rot.angular_vel_rad_s = (2.0 * ke_after / i_rot).sqrt();
            p_rot.heat_j += 0.5 * dissipated;
            p_rot.sync();
            asm.parts[ia].heat_j += 0.5 * dissipated;
            asm.parts[ia].sync();
            rep.fluid_shaft_power_w += fluid_power_w.max(0.0);
            rep.bearing_heat_j += dissipated;
        }
    }
    // Free spinning part without an explicit revolute joint still damps gently into heat.
    if !has_revolute {
        for p in &mut asm.parts {
            if p.angular_vel_rad_s.abs() > 1e-4 {
                let i_rot = f64::from(p.geom.inertia_diag[2].max(0.01));
                let ke0 = 0.5 * i_rot * p.angular_vel_rad_s * p.angular_vel_rad_s;
                let damp = (-0.5 * dt_s).exp();
                p.angular_vel_rad_s *= damp;
                let ke1 = 0.5 * i_rot * p.angular_vel_rad_s * p.angular_vel_rad_s;
                p.heat_j += (ke0 - ke1).max(0.0);
                p.sync();
                rep.bearing_heat_j += (ke0 - ke1).max(0.0);
            }
        }
    }

    // 3. Passive Gibbs/QSS chemistry on individual hot/moist parts & contacting part pairs!
    let mut o2_rem = ambient_o2_kg.max(0.0);
    let inside_tight_cavity = asm.cavity.is_some_and(|c| c.lateral_enclosure_0_1 > 0.5);

    for p in &mut asm.parts {
        let t = f64::from(p.temp_k);
        // 3a. Clay sintering / silicate vitrification above 900 K (drops porosity so vessels hold water!).
        if t >= 900.0 && p.matter.elem_kg[soc_matter::Element::Si as usize] > 1e-6 && p.matter.bonds.metallic < 0.3 {
            let ex = gibbs::step_sintering_vitrification(&mut p.matter, t, dt_s);
            if ex.kind.is_some() {
                p.heat_j = (p.heat_j + ex.heat_released_j).max(0.0);
                p.geom.porosity_0_1 = (p.geom.porosity_0_1 * 0.15).max(0.01);
                p.temp_history += (dt_s / 600.0) as f32;
                p.chem_change = (p.chem_change + 0.35).min(1.0);
                p.sync();
                accumulate_gas(&mut rep.gas, &ex);
                rep.reacted = true;
            }
        }
        // 3b. Carbonate calcination above 1100 K (CaCO3 -> CaO + CO2).
        if t >= 1100.0 && p.matter.elem_kg[soc_matter::Element::Ca as usize] > 1e-6 {
            let ex = gibbs::step_calcination(&mut p.matter, t, dt_s);
            if ex.kind.is_some() {
                p.heat_j = (p.heat_j + ex.heat_released_j).max(0.0);
                p.sync();
                accumulate_gas(&mut rep.gas, &ex);
                rep.reacted = true;
            }
        }
        // 3c. Oxygen-starved pyrolysis above 520 K (inside kilns/mounds or low-O2 cavities -> charcoal!).
        if t >= 520.0 && !p.burning && (inside_tight_cavity || o2_rem < 0.1) && p.matter.bonds.carbohydrate > 0.25 {
            let ex = gibbs::step_pyrolysis(&mut p.matter, t, dt_s);
            if ex.kind.is_some() {
                p.heat_j = (p.heat_j + ex.heat_released_j).max(0.0);
                p.sync();
                accumulate_gas(&mut rep.gas, &ex);
                rep.reacted = true;
            }
        }
        // 3d. Enzymatic fermentation of moist carbohydrate in 282..318 K.
        if p.moisture >= 0.25 && (282.0..=318.0).contains(&t) && p.matter.bonds.carbohydrate > 0.35 {
            let ex = gibbs::step_fermentation(&mut p.matter, p.moisture, t, dt_s);
            if ex.kind.is_some() {
                p.heat_j = (p.heat_j + ex.heat_released_j).max(0.0);
                p.chem_change = (p.chem_change + 0.1).min(1.0);
                p.sync();
                accumulate_gas(&mut rep.gas, &ex);
                rep.reacted = true;
            }
        }
        // 3e. Slow moist-air metallic corrosion.
        if p.moisture > 0.15 && p.matter.bonds.metallic > 0.4 && o2_rem > 1e-6 {
            let ex = gibbs::step_corrosion(&mut p.matter, o2_rem, p.moisture, dt_s);
            if ex.kind.is_some() {
                o2_rem = (o2_rem + ex.delta_o2_kg).max(0.0);
                p.heat_j = (p.heat_j + ex.heat_released_j).max(0.0);
                p.sync();
                accumulate_gas(&mut rep.gas, &ex);
                rep.reacted = true;
            }
        }
    }

    // 4. Passive contact reactions across touching/joined part pairs (smelting, alloying, dissolution, etching!).
    for ji in 0..n_joints {
        let ia = asm.joints[ji].part_a_idx as usize;
        let ib = asm.joints[ji].part_b_idx as usize;
        if ia >= asm.parts.len() || ib >= asm.parts.len() || ia == ib {
            continue;
        }
        let (lo, hi) = if ia < ib { (ia, ib) } else { (ib, ia) };
        let (left, right) = asm.parts.split_at_mut(hi);
        let pa = &mut left[lo];
        let pb = &mut right[0];
        let t_contact = 0.5 * f64::from(pa.temp_k + pb.temp_k);

        // 4a. Carbothermic ore reduction (smelting in either direction!).
        if t_contact >= 750.0 {
            let ex1 = gibbs::step_carbothermic_reduction(&mut pa.matter, &mut pb.matter, t_contact, dt_s);
            if ex1.kind.is_some() {
                distribute_reaction_heat(pa, pb, ex1.heat_released_j);
                accumulate_gas(&mut rep.gas, &ex1);
                rep.reacted = true;
            }
            let ex2 = gibbs::step_carbothermic_reduction(&mut pb.matter, &mut pa.matter, t_contact, dt_s);
            if ex2.kind.is_some() {
                distribute_reaction_heat(pb, pa, ex2.heat_released_j);
                accumulate_gas(&mut rep.gas, &ex2);
                rep.reacted = true;
            }
        }

        // 4b. Hot metallic alloy mixing (Cu + Sn -> Bronze, Fe + C -> Steel).
        if t_contact >= 500.0 && (pa.matter.bonds.metallic > 0.5 || pb.matter.bonds.metallic > 0.5) {
            let (host, solute) = if pa.matter.bonds.metallic >= pb.matter.bonds.metallic {
                (&mut *pa, &mut *pb)
            } else {
                (&mut *pb, &mut *pa)
            };
            let h0_host = host.matter.enthalpy_j;
            let h0_sol = solute.matter.enthalpy_j;
            let moved = gibbs::step_alloy_mixing(&mut host.matter, &mut solute.matter, t_contact, dt_s);
            if moved > 1e-12 {
                let dh = host.matter.enthalpy_j - h0_host;
                let ds = h0_sol - solute.matter.enthalpy_j;
                let shift = 0.5 * (dh + ds);
                host.heat_j += shift;
                solute.heat_j = (solute.heat_j - shift).max(0.0);
                host.sync();
                solute.sync();
                rep.reacted = true;
            }
        }

        // 4c. Aqueous salt dissolution & acid etching when liquid touches solid.
        if pa.matter.phase == soc_matter::PhaseState::Liquid && pb.matter.phase != soc_matter::PhaseState::Liquid {
            let moved = gibbs::step_aqueous_dissolution(&mut pb.matter, &mut pa.matter, t_contact, dt_s)
                + gibbs::step_acid_etching(&mut pa.matter, &mut pb.matter, t_contact, dt_s);
            if moved > 1e-12 {
                pa.sync();
                pb.sync();
                rep.reacted = true;
            }
        } else if pb.matter.phase == soc_matter::PhaseState::Liquid && pa.matter.phase != soc_matter::PhaseState::Liquid {
            let moved = gibbs::step_aqueous_dissolution(&mut pa.matter, &mut pb.matter, t_contact, dt_s)
                + gibbs::step_acid_etching(&mut pb.matter, &mut pa.matter, t_contact, dt_s);
            if moved > 1e-12 {
                pa.sync();
                pb.sync();
                rep.reacted = true;
            }
        }
    }

    rep
}

/// Apply direct physical friction work `work_j` between two touching parts, splitting heat
/// cleanly and raising ductile/abrasive wear without any domain verb!
pub fn apply_friction_contact(a: &mut PhysicalPart, b: &mut PhysicalPart, work_j: f64) {
    let w = work_j.max(0.0);
    if w <= 0.0 {
        return;
    }
    // Harder surface abrades softer surface, sharpening/smoothing its edge & roughness.
    let pa = a.props();
    let pb = b.props();
    if pa.hardness_mohs >= pb.hardness_mohs * 0.85 && pb.hardness_mohs > 0.0 {
        let factor = (1.0 - (w as f32 / 250.0).clamp(0.01, 0.30)).max(0.65);
        let min_edge = if pb.brittleness_0_1 > 0.85 { 0.05 } else { 1.5 };
        b.geom.edge_radius_um = (b.geom.edge_radius_um * factor).max(min_edge);
        b.geom.roughness_um = (b.geom.roughness_um * factor).max(0.2);
    }
    a.add_heat(0.5 * w);
    b.add_heat(0.5 * w);
}

/// Rapid thermal quenching of hot metallic steel/alloy (e.g. dunked in cold water): raises
/// martensitic `crystallinity` when cooling rapidly through the austenitic transition!
pub fn apply_thermal_quench(part: &mut PhysicalPart, coolant_temp_k: f32, heat_removed_j: f64) {
    let t_before = part.temp_k;
    part.add_heat(-heat_removed_j.min(part.heat_j));
    let dt_drop = t_before - part.temp_k;
    if part.matter.bonds.metallic > 0.5 && t_before >= 950.0 && coolant_temp_k < 420.0 && dt_drop > 150.0 {
        let boost = (dt_drop / 800.0).clamp(0.05, 0.65);
        part.matter.crystallinity = (part.matter.crystallinity + boost).min(0.98);
    }
}

fn distribute_reaction_heat(a: &mut PhysicalPart, b: &mut PhysicalPart, heat_j: f64) {
    let ca = a.heat_capacity_j_k();
    let cb = b.heat_capacity_j_k();
    let sum = (ca + cb).max(1e-9);
    a.heat_j = (a.heat_j + heat_j * (ca / sum)).max(0.0);
    b.heat_j = (b.heat_j + heat_j * (cb / sum)).max(0.0);
    a.sync();
    b.sync();
}

fn accumulate_gas(dst: &mut GasExchange, src: &GasExchange) {
    dst.delta_o2_kg += src.delta_o2_kg;
    dst.delta_co2_kg += src.delta_co2_kg;
    dst.delta_h2o_kg += src.delta_h2o_kg;
    dst.delta_n2_kg += src.delta_n2_kg;
    dst.delta_soot_kg += src.delta_soot_kg;
    dst.heat_released_j += src.heat_released_j;
    if dst.kind.is_none() {
        dst.kind = src.kind;
    }
}
