use crate::cache::BehaviorCache;
use crate::marks::PhysicalMark;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use th_core::{AgentId, AssemblyId, CanonicalHasher, PartId, WorldPos};
use th_materials::{MaterialMix, MaterialProps, MaterialTable, describe_material_props};

/// Exact geometry record from objects_and_language_spec.md.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PartGeometry {
    pub length_m: f32,
    pub width_m: f32,
    pub thickness_m: f32,
    /// 0.0 = straight; > 0 = curved (1 / radius).
    pub curvature_inv_m: f32,
    /// Sharpness: ~0.05 obsidian flake, ~5 honed metal, ~5000 blunt rock. Must be > 0 (INV-03).
    pub edge_radius_um: f32,
    /// Wedge angle in radians: slice vs split vs crush.
    pub bevel_angle_rad: f32,
    /// Surface roughness in micrometres.
    pub roughness_um: f32,
    /// Inside volume in m^3 (bowls, pipes, crucibles, shelters).
    pub hollow_vol_m3: f32,
    /// Center of mass relative to main axis (m).
    pub com_offset_m: [f32; 3],
    /// Principal moments of inertia (kg*m^2).
    pub inertia_diag: [f32; 3],
}

impl PartGeometry {
    pub fn from_box_and_edge(
        length_m: f32,
        width_m: f32,
        thickness_m: f32,
        mass_kg: f32,
        edge_radius_um: f32,
        bevel_angle_rad: f32,
    ) -> Self {
        let l = length_m.max(1e-4);
        let w = width_m.max(1e-4);
        let t = thickness_m.max(1e-4);
        let m = mass_kg.max(1e-5);
        // Solid rectangular prism principal inertia about center of mass.
        let ix = m * (w * w + t * t) / 12.0;
        let iy = m * (l * l + t * t) / 12.0;
        let iz = m * (l * l + w * w) / 12.0;
        Self {
            length_m: l,
            width_m: w,
            thickness_m: t,
            curvature_inv_m: 0.0,
            edge_radius_um: edge_radius_um.max(0.02),
            bevel_angle_rad: bevel_angle_rad.clamp(0.05, 2.8),
            roughness_um: 50.0,
            hollow_vol_m3: 0.0,
            com_offset_m: [l * 0.5, 0.0, 0.0],
            inertia_diag: [ix, iy, iz],
        }
    }

    pub fn is_valid(&self) -> bool {
        self.length_m.is_finite()
            && self.length_m > 0.0
            && self.width_m.is_finite()
            && self.width_m > 0.0
            && self.thickness_m.is_finite()
            && self.thickness_m > 0.0
            && self.curvature_inv_m.is_finite()
            && self.curvature_inv_m >= 0.0
            && self.edge_radius_um.is_finite()
            && self.edge_radius_um > 0.0
            && self.bevel_angle_rad.is_finite()
            && self.bevel_angle_rad > 0.0
            && self.bevel_angle_rad < std::f32::consts::PI
            && self.roughness_um.is_finite()
            && self.roughness_um >= 0.0
            && self.hollow_vol_m3.is_finite()
            && self.hollow_vol_m3 >= 0.0
            && self.com_offset_m.iter().all(|v| v.is_finite())
            && self.inertia_diag.iter().all(|v| v.is_finite() && *v >= 0.0)
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f32(self.length_m);
        hasher.write_f32(self.width_m);
        hasher.write_f32(self.thickness_m);
        hasher.write_f32(self.curvature_inv_m);
        hasher.write_f32(self.edge_radius_um);
        hasher.write_f32(self.bevel_angle_rad);
        hasher.write_f32(self.roughness_um);
        hasher.write_f32(self.hollow_vol_m3);
        for v in self.com_offset_m {
            hasher.write_f32(v);
        }
        for v in self.inertia_diag {
            hasher.write_f32(v);
        }
    }
}

/// One solid/fluid piece with blend, geometry, mass, and continuous condition state (objects_and_language_spec.md).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhysicalPart {
    pub part_id: PartId,
    pub mix: MaterialMix,
    pub geom: PartGeometry,
    pub mass_kg: f32,
    pub temp_k: f32,
    pub crystallinity: f32,
    pub work_hardening: f32,
    pub fatigue_damage: f32,
    pub dopant_rx: f32,
    // Condition fields (Subsystem E):
    pub moisture: f32,
    pub temp_history: f32,
    pub microbe_load: f32,
    pub chem_change: f32,
}

impl PhysicalPart {
    pub fn new(part_id: PartId, mix: MaterialMix, geom: PartGeometry, mass_kg: f32, temp_k: f32) -> Self {
        Self {
            part_id,
            mix,
            geom,
            mass_kg: mass_kg.max(1e-5),
            temp_k: temp_k.max(2.7),
            crystallinity: 0.2,
            work_hardening: 0.0,
            fatigue_damage: 0.0,
            dopant_rx: 0.0,
            moisture: 0.1,
            temp_history: 0.0,
            microbe_load: 0.0,
            chem_change: 0.0,
        }
    }

    /// INV-03 validity check.
    pub fn is_valid(&self) -> bool {
        self.mix.is_valid()
            && self.geom.is_valid()
            && self.mass_kg.is_finite()
            && self.mass_kg >= 0.0
            && self.temp_k.is_finite()
            && self.temp_k >= 2.7
            && self.crystallinity.is_finite()
            && (0.0..=1.0).contains(&self.crystallinity)
            && self.work_hardening.is_finite()
            && (0.0..=1.0).contains(&self.work_hardening)
            && self.fatigue_damage.is_finite()
            && (0.0..=1.0).contains(&self.fatigue_damage)
            && self.dopant_rx.is_finite()
            && (-1.0..=1.0).contains(&self.dopant_rx)
            && self.moisture.is_finite()
            && (0.0..=1.0).contains(&self.moisture)
            && self.temp_history.is_finite()
            && self.temp_history >= 0.0
            && self.microbe_load.is_finite()
            && self.microbe_load >= 0.0
            && self.chem_change.is_finite()
            && (0.0..=1.0).contains(&self.chem_change)
    }

    /// Effective physical properties modulated by per-object condition & processing state (OQ-08).
    pub fn effective_props(&self, table: &MaterialTable) -> MaterialProps {
        let mut p = self.mix.effective_props(table);
        // Quench crystallinity + work hardening raise hardness & tensile strength of metals/ceramics.
        if p.hardness_mohs > 0.0 && p.bandgap_ev == 0.0 && p.log10_elec_cond_s_m > 3.0 {
            let harden_boost = 1.0 + 0.55 * self.crystallinity + 0.35 * self.work_hardening;
            p.hardness_mohs = (p.hardness_mohs * harden_boost).min(10.0);
            p.tensile_mpa *= 1.0 + 0.8 * self.crystallinity + 0.4 * self.work_hardening;
        }
        // Fatigue degrades tensile strength.
        p.tensile_mpa *= (1.0 - 0.8 * self.fatigue_damage).max(0.05);
        // Dopant shift modulates solid-state Rx.
        p.rx_polarity = (p.rx_polarity + self.dopant_rx).clamp(-1.0, 1.0);
        // Microbial spoilage degrades bio_utility toward toxicity!
        if self.microbe_load > 0.05 {
            let spoil_penalty = (self.microbe_load * 0.85).min(1.6);
            p.bio_utility = (p.bio_utility - spoil_penalty).clamp(-1.0, 1.0);
        }
        // Cooking (heat-driven chem_change on raw edible matter with low microbe load) improves bio_utility.
        if p.bio_utility > 0.2 && self.temp_history > 0.5 && self.microbe_load < 0.2 {
            p.bio_utility = (p.bio_utility + 0.35 * self.chem_change).clamp(-1.0, 0.98);
        }
        // Moisture lowers effective combustion energy.
        if p.combustion_mj_kg > 0.0 {
            p.combustion_mj_kg *= (1.0 - 0.65 * self.moisture).max(0.1);
        }
        p
    }

    /// Approximate thermal energy stored relative to 2.7 K (Joules).
    /// Specific heat capacity estimated from density/group (~450 J/kgK metals, ~900 minerals, ~2000 organics, ~4184 water).
    pub fn specific_heat_j_kg_k(&self, table: &MaterialTable) -> f64 {
        let p = self.mix.effective_props(table);
        if p.hardness_mohs == 0.0 && p.bio_utility > 0.5 {
            4184.0
        } else if p.bandgap_ev == 0.0 && p.log10_elec_cond_s_m > 3.0 {
            450.0
        } else if p.combustion_mj_kg > 5.0 {
            1800.0
        } else {
            850.0
        }
    }

    pub fn thermal_energy_j(&self, table: &MaterialTable) -> f64 {
        f64::from(self.mass_kg) * self.specific_heat_j_kg_k(table) * f64::from(self.temp_k - 2.7)
    }

    pub fn chemical_energy_j(&self, table: &MaterialTable) -> f64 {
        let p = self.mix.effective_props(table);
        f64::from(self.mass_kg) * f64::from(p.combustion_mj_kg) * 1_000_000.0
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u64(self.part_id.raw());
        self.mix.hash_into(hasher);
        self.geom.hash_into(hasher);
        hasher.write_f32(self.mass_kg);
        hasher.write_f32(self.temp_k);
        hasher.write_f32(self.crystallinity);
        hasher.write_f32(self.work_hardening);
        hasher.write_f32(self.fatigue_damage);
        hasher.write_f32(self.dopant_rx);
        hasher.write_f32(self.moisture);
        hasher.write_f32(self.temp_history);
        hasher.write_f32(self.microbe_load);
        hasher.write_f32(self.chem_change);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhysicalJoint {
    pub part_a_idx: u16,
    pub part_b_idx: u16,
    pub binding_mix: MaterialMix,
    pub binding_mass_kg: f32,
    pub shear_limit_n: f32,
    pub torque_limit_nm: f32,
    pub tightness_0_1: f32,
}

impl PhysicalJoint {
    pub fn is_valid(&self, part_count: usize) -> bool {
        (self.part_a_idx as usize) < part_count
            && (self.part_b_idx as usize) < part_count
            && self.part_a_idx != self.part_b_idx
            && self.binding_mix.is_valid()
            && self.binding_mass_kg.is_finite()
            && self.binding_mass_kg >= 0.0
            && self.shear_limit_n.is_finite()
            && self.shear_limit_n >= 0.0
            && self.torque_limit_nm.is_finite()
            && self.torque_limit_nm >= 0.0
            && self.tightness_0_1.is_finite()
            && (0.0..=1.0).contains(&self.tightness_0_1)
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u16(self.part_a_idx);
        hasher.write_u16(self.part_b_idx);
        self.binding_mix.hash_into(hasher);
        hasher.write_f32(self.binding_mass_kg);
        hasher.write_f32(self.shear_limit_n);
        hasher.write_f32(self.torque_limit_nm);
        hasher.write_f32(self.tightness_0_1);
    }
}

/// Emergent enclosure properties when joined surfaces block air and rain (PRD 5.3 Subsystem F).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EnclosureMetrics {
    pub interior_vol_m3: f32,
    pub rain_shield_0_1: f32,
    pub airtightness_0_1: f32,
    /// Effective thermal resistance (m^2*K/W).
    pub insulation_r: f32,
    pub interior_temp_k: f32,
    pub interior_humidity: f32,
}

impl EnclosureMetrics {
    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f32(self.interior_vol_m3);
        hasher.write_f32(self.rain_shield_0_1);
        hasher.write_f32(self.airtightness_0_1);
        hasher.write_f32(self.insulation_r);
        hasher.write_f32(self.interior_temp_k);
        hasher.write_f32(self.interior_humidity);
    }
}

/// Every tool, container, shelter, hearth, kiln, machine, or circuit is an AssemblyInstance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssemblyInstance {
    pub instance_id: AssemblyId,
    pub pos: WorldPos,
    pub parts: SmallVec<[PhysicalPart; 8]>,
    pub joints: SmallVec<[PhysicalJoint; 8]>,
    pub grip_point_m: [f32; 3],
    pub creator_id: Option<AgentId>,
    pub created_tick: u64,
    pub marks: Vec<PhysicalMark>,
    pub enclosure: Option<EnclosureMetrics>,
    pub cache: Option<BehaviorCache>,
}

impl AssemblyInstance {
    pub fn single_part(
        instance_id: AssemblyId,
        pos: WorldPos,
        part: PhysicalPart,
        creator_id: Option<AgentId>,
        created_tick: u64,
    ) -> Self {
        let mut parts = SmallVec::new();
        parts.push(part);
        Self {
            instance_id,
            pos,
            parts,
            joints: SmallVec::new(),
            grip_point_m: [0.0, 0.0, 0.0],
            creator_id,
            created_tick,
            marks: Vec::new(),
            enclosure: None,
            cache: None,
        }
    }

    pub fn total_mass_kg(&self) -> f64 {
        let part_mass: f64 = self.parts.iter().map(|p| f64::from(p.mass_kg)).sum();
        let joint_mass: f64 = self.joints.iter().map(|j| f64::from(j.binding_mass_kg)).sum();
        part_mass + joint_mass
    }

    pub fn total_thermal_energy_j(&self, table: &MaterialTable) -> f64 {
        self.parts.iter().map(|p| p.thermal_energy_j(table)).sum()
    }

    pub fn total_chemical_energy_j(&self, table: &MaterialTable) -> f64 {
        self.parts.iter().map(|p| p.chemical_energy_j(table)).sum()
    }

    pub fn primary_part(&self) -> Option<&PhysicalPart> {
        self.parts.first()
    }

    pub fn is_valid(&self) -> bool {
        self.pos.is_valid()
            && !self.parts.is_empty()
            && self.parts.iter().all(PhysicalPart::is_valid)
            && self.joints.iter().all(|j| j.is_valid(self.parts.len()))
            && self.grip_point_m.iter().all(|v| v.is_finite())
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u64(self.instance_id.raw());
        hasher.write_f64(self.pos.x_m);
        hasher.write_f64(self.pos.y_m);
        hasher.write_i8(self.pos.layer);
        hasher.write_u32(self.parts.len() as u32);
        for p in &self.parts {
            p.hash_into(hasher);
        }
        hasher.write_u32(self.joints.len() as u32);
        for j in &self.joints {
            j.hash_into(hasher);
        }
        for g in self.grip_point_m {
            hasher.write_f32(g);
        }
        hasher.write_u64(self.creator_id.map_or(0, AgentId::raw));
        hasher.write_u64(self.created_tick);
        hasher.write_u32(self.marks.len() as u32);
        for m in &self.marks {
            m.hash_into(hasher);
        }
        if let Some(enc) = &self.enclosure {
            hasher.write_u8(1);
            enc.hash_into(hasher);
        } else {
            hasher.write_u8(0);
        }
        if let Some(cache) = &self.cache {
            hasher.write_u8(1);
            cache.hash_into(hasher);
        } else {
            hasher.write_u8(0);
        }
    }
}

/// Observer-only plain description built purely from physical properties (PRD 8.2).
pub fn describe_assembly(assembly: &AssemblyInstance, table: &MaterialTable) -> String {
    if let Some(cache) = &assembly.cache {
        return cache.functional_tag.clone();
    }
    let Some(primary) = assembly.primary_part() else {
        return "empty assembly".to_string();
    };
    let props = primary.effective_props(table);
    let mat_desc = describe_material_props(&props);

    if let Some(enc) = &assembly.enclosure {
        let thermal_adj = if enc.interior_temp_k > 400.0 {
            "heated "
        } else if enc.insulation_r > 0.8 {
            "insulated "
        } else {
            ""
        };
        return format!("closed {thermal_adj}{mat_desc} chamber ({} parts)", assembly.parts.len());
    }

    let mut shape_desc = Vec::new();
    if primary.geom.edge_radius_um < 25.0 {
        shape_desc.push("sharp");
    }
    if primary.geom.hollow_vol_m3 > 0.0005 {
        shape_desc.push("hollow");
    }
    if assembly.parts.len() > 1 {
        shape_desc.push("joined");
    }
    if !assembly.marks.is_empty() {
        shape_desc.push("marked");
    }
    if shape_desc.is_empty() {
        mat_desc
    } else {
        format!("{} {}", shape_desc.join(" "), mat_desc)
    }
}
