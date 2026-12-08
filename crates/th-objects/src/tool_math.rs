use crate::part::{AssemblyInstance, EnclosureMetrics, PartGeometry, PhysicalPart};
use th_core::PartId;
use th_materials::MaterialTable;

const GRAVITY_M_S2: f32 = 9.80665;

/// Cutting pressure in Pascals: sigma_cut = F / (w * 2r) (objects_and_language_spec.md).
#[inline]
pub fn cutting_pressure_pa(force_n: f32, contact_width_m: f32, edge_radius_um: f32) -> f32 {
    let w = contact_width_m.max(1e-5);
    let r_m = (edge_radius_um.max(0.02)) * 1e-6;
    force_n.max(0.0) / (w * 2.0 * r_m)
}

/// Crush waste fraction proportional to (t * tan(theta / 2)) / d (objects_and_language_spec.md).
#[inline]
pub fn crush_waste_fraction(thickness_m: f32, bevel_angle_rad: f32, target_depth_m: f32) -> f32 {
    let d = target_depth_m.max(1e-4);
    let half_angle = (bevel_angle_rad * 0.5).clamp(0.02, 1.45);
    let raw = (thickness_m.max(1e-5) * half_angle.tan()) / d;
    raw.clamp(0.0, 0.95)
}

/// Control/stamina cost proportional to m * g * delta_r + I * omega (objects_and_language_spec.md).
#[inline]
pub fn control_cost_j(
    mass_kg: f32,
    grip_point_m: [f32; 3],
    com_offset_m: [f32; 3],
    inertia_diag: [f32; 3],
    angular_speed_rad_s: f32,
) -> f32 {
    let dx = com_offset_m[0] - grip_point_m[0];
    let dy = com_offset_m[1] - grip_point_m[1];
    let dz = com_offset_m[2] - grip_point_m[2];
    let delta_r = (dx * dx + dy * dy + dz * dz).sqrt();
    let i_eff = inertia_diag[2] + mass_kg * delta_r * delta_r;
    let torque_term = mass_kg * GRAVITY_M_S2 * delta_r;
    let inertia_term = i_eff * angular_speed_rad_s.abs();
    (torque_term + inertia_term).max(0.01)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CutOutcome {
    pub succeeded: bool,
    pub pressure_pa: f32,
    pub required_force_n: f32,
    pub crush_waste_frac: f32,
    pub control_cost_j: f32,
    pub edge_wear_um: f32,
}

/// Evaluate cutting a target part with a tool assembly (INV-06).
pub fn evaluate_cut(
    tool: &AssemblyInstance,
    target: &PhysicalPart,
    applied_force_n: f32,
    table: &MaterialTable,
) -> CutOutcome {
    let Some(blade) = tool.primary_part() else {
        return CutOutcome {
            succeeded: false,
            pressure_pa: 0.0,
            required_force_n: f32::INFINITY,
            crush_waste_frac: 1.0,
            control_cost_j: 0.0,
            edge_wear_um: 0.0,
        };
    };
    let tool_props = blade.effective_props(table);
    let target_props = target.effective_props(table);

    let contact_width_m = blade.geom.width_m.min(target.geom.width_m).max(0.005);
    let pressure_pa = cutting_pressure_pa(applied_force_n, contact_width_m, blade.geom.edge_radius_um);
    // Target tensile strength in Pa (minimum 0.1 MPa for very soft organic flesh).
    let target_strength_pa = (target_props.tensile_mpa.max(0.1)) * 1_000_000.0;
    let r_m = blade.geom.edge_radius_um.max(0.02) * 1e-6;
    let required_force_n = target_strength_pa * contact_width_m * 2.0 * r_m;

    let harder_enough = tool_props.hardness_mohs > target_props.hardness_mohs;
    let succeeded = harder_enough && pressure_pa >= target_strength_pa;

    let crush_waste_frac = crush_waste_fraction(
        blade.geom.thickness_m,
        blade.geom.bevel_angle_rad,
        target.geom.thickness_m,
    );
    let total_mass = tool.total_mass_kg() as f32;
    let control_cost = control_cost_j(
        total_mass,
        tool.grip_point_m,
        blade.geom.com_offset_m,
        blade.geom.inertia_diag,
        4.0,
    );
    let hardness_ratio = (target_props.hardness_mohs / tool_props.hardness_mohs.max(0.1)).clamp(0.01, 2.0);
    let edge_wear_um = if succeeded {
        0.05 * hardness_ratio * (1.0 + tool_props.brittleness_0_1)
    } else {
        0.25 * hardness_ratio
    };

    CutOutcome {
        succeeded,
        pressure_pa,
        required_force_n,
        crush_waste_frac,
        control_cost_j: control_cost,
        edge_wear_um,
    }
}

#[derive(Debug, Clone)]
pub struct FractureOutcome {
    pub fractured: bool,
    /// Newly detached flake (if fractured), with mass strictly conserved from target.
    pub flake: Option<PhysicalPart>,
}

/// Striking a brittle solid with a harder/dense striker flakes off a sharp edge while strictly conserving mass (INV-01).
pub fn evaluate_strike_fracture(
    striker: &PhysicalPart,
    target: &mut PhysicalPart,
    impact_energy_j: f32,
    new_part_id: PartId,
    table: &MaterialTable,
) -> FractureOutcome {
    let s_props = striker.effective_props(table);
    let t_props = target.effective_props(table);
    if t_props.hardness_mohs <= 0.0 || target.mass_kg < 0.04 {
        return FractureOutcome {
            fractured: false,
            flake: None,
        };
    }

    // Brittle fracture threshold: B > 0.65 and sufficient impact energy.
    let energy_threshold = 2.0 + 0.05 * t_props.tensile_mpa * (1.0 - t_props.brittleness_0_1 * 0.8);
    if t_props.brittleness_0_1 < 0.65 || impact_energy_j < energy_threshold {
        // Ductile/malleable material deforms & work-hardens instead of flaking!
        if t_props.brittleness_0_1 < 0.35 && s_props.hardness_mohs >= t_props.hardness_mohs * 0.7 {
            target.work_hardening = (target.work_hardening + 0.12).min(1.0);
            // Hammering thins the piece and spreads it: its volume stays the same.
            let t0 = target.geom.thickness_m;
            target.geom.thickness_m = (t0 * 0.92).max(0.0005);
            target.geom.length_m *= t0 / target.geom.thickness_m;
            target.geom.edge_radius_um = (target.geom.edge_radius_um * 0.78).max(3.0);
        }
        return FractureOutcome {
            fractured: false,
            flake: None,
        };
    }

    // Conserve mass strictly: the flake is an exact slice (matter, water, heat) of the core.
    let flake_mass = (target.mass_kg * 0.18).max(0.015).min(target.mass_kg * 0.45);
    let frac = f64::from(flake_mass) / target.total_kg().max(1e-12);
    let old_dry = target.dry_kg();
    let slice = target.take_fraction(frac);
    target.rescale_geometry_to_mass(old_dry);

    // Higher brittleness (e.g., obsidian 0.99, flint 0.94) yields sharper conchoidal edges!
    let sharpness_factor = (1.0 - t_props.brittleness_0_1).max(0.005);
    let edge_radius_um = (sharpness_factor * 40.0).clamp(0.05, 45.0);
    let flake_geom = PartGeometry::from_box_and_edge(
        (target.geom.length_m * 0.55).clamp(0.04, 0.25),
        (target.geom.width_m * 0.45).clamp(0.02, 0.12),
        (target.geom.thickness_m * 0.22).clamp(0.001, 0.015),
        flake_mass,
        edge_radius_um,
        0.28,
    );
    let mut comp = [0.0f64; 4];
    for (i, c) in comp.iter_mut().enumerate() {
        *c = slice.comp[i].1;
    }
    let mut flake = PhysicalPart::from_components(new_part_id, target.mix.mat_ids, comp, slice.water_kg, flake_geom, target.temp_k);
    flake.heat_j = slice.heat_j;
    flake.sync();
    flake.crystallinity = target.crystallinity;

    FractureOutcome {
        fractured: true,
        flake: Some(flake),
    }
}

/// Grinding with a harder abrasive lowers edge radius and surface roughness.
pub fn evaluate_grind(
    abrasive: &PhysicalPart,
    target: &mut PhysicalPart,
    work_j: f32,
    table: &MaterialTable,
) -> bool {
    let a_props = abrasive.effective_props(table);
    let t_props = target.effective_props(table);
    if a_props.hardness_mohs < t_props.hardness_mohs * 0.85 || work_j <= 0.0 {
        return false;
    }
    let factor = (1.0 - (work_j / 250.0).clamp(0.02, 0.35)).max(0.65);
    let min_edge = if t_props.brittleness_0_1 > 0.85 { 0.05 } else { 1.5 };
    target.geom.edge_radius_um = (target.geom.edge_radius_um * factor).max(min_edge);
    target.geom.roughness_um = (target.geom.roughness_um * factor).max(0.2);
    true
}

/// Wall and roof area needed to cover a dome around a sitting adult (m^2).
pub const MIN_SHELTER_SURFACE_M2: f32 = 4.0;

/// Detect whether an assembly of joined surfaces forms an enclosure (shelter, kiln, storage chamber).
pub fn evaluate_enclosure(assembly: &AssemblyInstance, ambient_temp_k: f32, ambient_humidity: f32, table: &MaterialTable) -> Option<EnclosureMetrics> {
    // Either a single large hollow vessel/chamber or >= 3 joined structural parts with sufficient surface area.
    let total_hollow: f32 = assembly.parts.iter().map(|p| p.geom.hollow_vol_m3).sum();
    let surface_area_m2: f32 = assembly
        .parts
        .iter()
        .map(|p| p.geom.length_m * p.geom.width_m)
        .sum();
    // Joined surfaces enclose a person only if, all connected, they could cover a dome around
    // someone sitting (radius 0.8 m, so 2 * pi * 0.8^2 = 4 m^2 of wall and roof).
    let connected = assembly.joints.len() + 1 >= assembly.parts.len();
    let is_structural_enclosure = assembly.parts.len() >= 3 && connected && surface_area_m2 >= MIN_SHELTER_SURFACE_M2;
    let is_hollow_chamber = total_hollow >= 0.02;

    if !is_structural_enclosure && !is_hollow_chamber {
        return None;
    }

    let mut weighted_r = 0.0f32;
    let mut total_mass = 0.0f32;
    for p in &assembly.parts {
        let props = p.effective_props(table);
        let r_part = p.geom.thickness_m / props.thermal_cond_w_mk.max(0.01);
        weighted_r += r_part * p.mass_kg;
        total_mass += p.mass_kg;
    }
    let insulation_r = (weighted_r / total_mass.max(1e-4)).clamp(0.05, 10.0);
    let joint_tightness = if assembly.joints.is_empty() {
        0.85
    } else {
        assembly.joints.iter().map(|j| j.tightness_0_1).sum::<f32>() / (assembly.joints.len() as f32)
    };
    let interior_vol_m3 = if is_hollow_chamber {
        total_hollow
    } else {
        // Volume of the dome the surfaces could cover.
        let r = (surface_area_m2 / (2.0 * std::f32::consts::PI)).sqrt();
        2.0 / 3.0 * std::f32::consts::PI * r * r * r
    };
    let airtightness_0_1 = (joint_tightness * 0.85 + 0.15 * (assembly.parts.len() as f32 / 6.0).min(1.0)).clamp(0.1, 0.99);
    let rain_shield_0_1 = (joint_tightness * 0.9 + 0.1).clamp(0.2, 1.0);

    Some(EnclosureMetrics {
        interior_vol_m3,
        rain_shield_0_1,
        airtightness_0_1,
        insulation_r,
        interior_temp_k: ambient_temp_k,
        interior_humidity: (ambient_humidity * (1.0 - 0.35 * rain_shield_0_1)).clamp(0.05, 1.0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use th_core::{AssemblyId, WorldPos};
    use th_materials::MaterialMix;

    #[test]
    fn inv06_sharper_thinner_lighter_blade_beats_heavy_blunt_blade() {
        let table = MaterialTable::builtin().unwrap();
        let fruit_geom = PartGeometry::from_box_and_edge(0.08, 0.08, 0.05, 0.15, 5000.0, 1.2);
        let fruit = PhysicalPart::new(PartId(1), MaterialMix::pure(34), fruit_geom, 0.15, 293.0);

        // Short, light, thin, sharp obsidian flake
        let sharp_geom = PartGeometry::from_box_and_edge(0.14, 0.03, 0.0012, 0.08, 0.1, 0.25);
        let sharp_tool = AssemblyInstance::single_part(
            AssemblyId(1),
            WorldPos::default(),
            PhysicalPart::new(PartId(2), MaterialMix::pure(2), sharp_geom, 0.08, 293.0),
            None,
            0,
        );

        // Long, heavy, thick, blunt granite club
        let heavy_geom = PartGeometry::from_box_and_edge(0.85, 0.06, 0.0045, 1.2, 500.0, 0.9);
        let heavy_tool = AssemblyInstance::single_part(
            AssemblyId(2),
            WorldPos::default(),
            PhysicalPart::new(PartId(3), MaterialMix::pure(4), heavy_geom, 1.2, 293.0),
            None,
            0,
        );

        let sharp_out = evaluate_cut(&sharp_tool, &fruit, 25.0, table);
        let heavy_out = evaluate_cut(&heavy_tool, &fruit, 25.0, table);

        assert!(sharp_out.succeeded);
        assert!(sharp_out.required_force_n < heavy_out.required_force_n);
        assert!(sharp_out.crush_waste_frac < heavy_out.crush_waste_frac);
        assert!(sharp_out.control_cost_j < heavy_out.control_cost_j);
    }

    #[test]
    fn strike_fracture_conserves_mass_and_creates_sharp_edge() {
        let table = MaterialTable::builtin().unwrap();
        let striker = PhysicalPart::new(
            PartId(1),
            MaterialMix::pure(3), // Basalt hammerstone
            PartGeometry::from_box_and_edge(0.12, 0.09, 0.07, 0.9, 5000.0, 1.2),
            0.9,
            293.0,
        );
        let mut flint = PhysicalPart::new(
            PartId(2),
            MaterialMix::pure(1), // Flint
            PartGeometry::from_box_and_edge(0.15, 0.10, 0.08, 1.0, 5000.0, 1.2),
            1.0,
            293.0,
        );
        let mass_before = flint.mass_kg;
        let out = evaluate_strike_fracture(&striker, &mut flint, 15.0, PartId(3), table);
        assert!(out.fractured);
        let flake = out.flake.expect("flake created");
        assert!((flint.mass_kg + flake.mass_kg - mass_before).abs() < 1e-6);
        assert!(flake.geom.edge_radius_um < 5.0);
    }
}
