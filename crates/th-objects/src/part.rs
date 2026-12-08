// Parallel fixed-size arrays (mat_ids, comp_kg, fractions) are indexed together.
#![allow(clippy::needless_range_loop)]
use crate::cache::BehaviorCache;
use crate::marks::PhysicalMark;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use th_core::{AgentId, AssemblyId, CanonicalHasher, PartId, WorldPos};
use th_core::Inventory;
use th_materials::{MaterialMix, MaterialProps, MaterialTable, chem, describe_material_props};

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
///
/// Conservation: `comp_kg`, `water_kg`, and `heat_j` are the authoritative stores. `mix`, `mass_kg`,
/// `moisture`, and `temp_k` are derived views refreshed by [`PhysicalPart::sync`]; code must never
/// write them directly, or the change would not be booked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhysicalPart {
    pub part_id: PartId,
    /// Derived: dry-solid blend fractions of `comp_kg`.
    pub mix: MaterialMix,
    pub geom: PartGeometry,
    /// Derived: dry solids plus water (kg).
    pub mass_kg: f32,
    /// Derived: `heat_j / heat_capacity`.
    pub temp_k: f32,
    pub crystallinity: f32,
    pub work_hardening: f32,
    pub fatigue_damage: f32,
    pub dopant_rx: f32,
    // Condition fields (Subsystem E):
    /// Derived: water share of total mass (0..1).
    pub moisture: f32,
    pub temp_history: f32,
    pub microbe_load: f32,
    pub chem_change: f32,
    /// Authoritative dry mass of each blend component, aligned with `mix.mat_ids` (kg).
    pub comp_kg: [f64; 4],
    /// Authoritative absorbed or contained water (material 21) in kg.
    pub water_kg: f64,
    /// Authoritative sensible heat `C * T` in joules.
    pub heat_j: f64,
    /// True while a combustible component is burning.
    pub burning: bool,
}

/// A slice of matter removed from a part: exact component masses, water, and heat.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PartSlice {
    pub comp: [(u16, f64); 4],
    pub water_kg: f64,
    pub heat_j: f64,
}

impl PartSlice {
    pub fn dry_kg(&self) -> f64 {
        self.comp.iter().map(|c| c.1).sum()
    }
}

fn table() -> &'static MaterialTable {
    MaterialTable::builtin().expect("builtin 200-material table")
}

impl PhysicalPart {
    /// Create a part of `mass_kg` dry matter at `temp_k`. The caller must book where the matter and
    /// the heat came from (a pool, another part, or the starting inventory).
    pub fn new(part_id: PartId, mix: MaterialMix, geom: PartGeometry, mass_kg: f32, temp_k: f32) -> Self {
        let m = f64::from(mass_kg.max(1e-5));
        let mut comp_kg = [0.0f64; 4];
        for (i, c) in comp_kg.iter_mut().enumerate() {
            if mix.mat_ids[i] != 0 {
                *c = m * f64::from(mix.mass_fracs[i]);
            }
        }
        Self::from_components(part_id, mix.mat_ids, comp_kg, 0.0, geom, temp_k)
    }

    /// Create a part from exact component masses (kg), water, and a temperature.
    pub fn from_components(
        part_id: PartId,
        mat_ids: [u16; 4],
        comp_kg: [f64; 4],
        water_kg: f64,
        geom: PartGeometry,
        temp_k: f32,
    ) -> Self {
        let mut p = Self {
            part_id,
            mix: MaterialMix {
                mat_ids,
                mass_fracs: [1.0, 0.0, 0.0, 0.0],
            },
            geom,
            mass_kg: 0.0,
            temp_k: temp_k.max(2.7),
            crystallinity: 0.2,
            work_hardening: 0.0,
            fatigue_damage: 0.0,
            dopant_rx: 0.0,
            moisture: 0.0,
            temp_history: 0.0,
            microbe_load: 0.0,
            chem_change: 0.0,
            comp_kg,
            water_kg: water_kg.max(0.0),
            heat_j: 0.0,
            burning: false,
        };
        p.heat_j = p.heat_capacity_j_k() * f64::from(temp_k.max(2.7));
        p.sync();
        p
    }

    /// Dry solid mass (kg).
    pub fn dry_kg(&self) -> f64 {
        self.comp_kg.iter().sum()
    }

    /// Total authoritative mass (kg).
    pub fn total_kg(&self) -> f64 {
        self.dry_kg() + self.water_kg
    }

    /// Heat capacity (J/K) from base material properties and water content.
    pub fn heat_capacity_j_k(&self) -> f64 {
        let t = table();
        let mut c = self.water_kg * chem::WATER_SPECIFIC_HEAT;
        for i in 0..4 {
            if self.mix.mat_ids[i] != 0 && self.comp_kg[i] > 0.0 {
                c += self.comp_kg[i] * chem::specific_heat_j_kg_k(&t.get(self.mix.mat_ids[i]).props);
            }
        }
        c.max(1e-9)
    }

    /// Refresh derived fields from the authoritative stores.
    pub fn sync(&mut self) {
        let dry = self.dry_kg();
        if dry > 0.0 {
            let mut fracs = [0.0f32; 4];
            let mut last = None;
            let mut acc = 0.0f32;
            for i in 0..4 {
                if self.mix.mat_ids[i] != 0 && self.comp_kg[i] > 0.0 {
                    fracs[i] = (self.comp_kg[i] / dry) as f32;
                    acc += fracs[i];
                    last = Some(i);
                } else {
                    self.comp_kg[i] = self.comp_kg[i].max(0.0);
                }
            }
            if let Some(l) = last {
                fracs[l] = (fracs[l] + (1.0 - acc)).max(0.0);
            }
            self.mix.mass_fracs = fracs;
        }
        let total = self.total_kg();
        self.mass_kg = total as f32;
        self.moisture = if total > 0.0 {
            (self.water_kg / total).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        self.heat_j = self.heat_j.max(0.0);
        self.temp_k = ((self.heat_j / self.heat_capacity_j_k()) as f32).max(2.7);
    }

    /// Add (or with a negative value, remove) heat and refresh the temperature.
    pub fn add_heat(&mut self, q_j: f64) {
        self.heat_j = (self.heat_j + q_j).max(0.0);
        self.sync();
    }

    /// Remove a fraction of every store (matter, water, heat) and return it exactly.
    pub fn take_fraction(&mut self, frac: f64) -> PartSlice {
        let f = frac.clamp(0.0, 1.0);
        let mut s = PartSlice::default();
        for i in 0..4 {
            let take = if f >= 1.0 { self.comp_kg[i] } else { self.comp_kg[i] * f };
            self.comp_kg[i] -= take;
            s.comp[i] = (self.mix.mat_ids[i], take);
        }
        let w = if f >= 1.0 { self.water_kg } else { self.water_kg * f };
        self.water_kg -= w;
        s.water_kg = w;
        let h = if f >= 1.0 { self.heat_j } else { self.heat_j * f };
        self.heat_j -= h;
        s.heat_j = h;
        self.sync();
        s
    }

    /// Remove a mass of one component together with the heat it holds at the part's current
    /// temperature. Returns (kg, heat_j); the caller puts both wherever the matter went.
    pub fn take_component(&mut self, slot: usize, kg: f64) -> (f64, f64) {
        if slot >= 4 || self.mix.mat_ids[slot] == 0 {
            return (0.0, 0.0);
        }
        let take = kg.clamp(0.0, self.comp_kg[slot]);
        if take <= 0.0 {
            return (0.0, 0.0);
        }
        let c = take * chem::specific_heat_j_kg_k(&table().get(self.mix.mat_ids[slot]).props);
        let q = (c * f64::from(self.temp_k)).min(self.heat_j);
        self.comp_kg[slot] -= take;
        self.heat_j -= q;
        self.sync();
        (take, q)
    }

    /// Slot holding `mat_id`, or an empty slot for it, if any.
    pub fn slot_for(&self, mat_id: u16) -> Option<usize> {
        (0..4)
            .find(|&i| self.mix.mat_ids[i] == mat_id && mat_id != 0)
            .or_else(|| (0..4).find(|&i| self.mix.mat_ids[i] == 0 || self.comp_kg[i] <= 0.0))
    }

    /// Whether every component of `slice` fits into this part's four blend slots.
    pub fn can_absorb(&self, slice: &PartSlice) -> bool {
        let mut ids = self.mix.mat_ids;
        let mut kg = self.comp_kg;
        for &(id, m) in &slice.comp {
            if id == 0 || m <= 0.0 {
                continue;
            }
            if let Some(i) = (0..4).find(|&i| ids[i] == id) {
                kg[i] += m;
            } else if let Some(i) = (0..4).find(|&i| ids[i] == 0 || kg[i] <= 0.0) {
                ids[i] = id;
                kg[i] = m;
            } else {
                return false;
            }
        }
        true
    }

    /// Merge a slice into this part. Returns false (and changes nothing) if it would need a fifth
    /// blend component.
    pub fn absorb(&mut self, slice: &PartSlice) -> bool {
        if !self.can_absorb(slice) {
            return false;
        }
        for &(id, m) in &slice.comp {
            if id == 0 || m <= 0.0 {
                continue;
            }
            if let Some(i) = (0..4).find(|&i| self.mix.mat_ids[i] == id) {
                self.comp_kg[i] += m;
            } else if let Some(i) = (0..4).find(|&i| self.mix.mat_ids[i] == 0 || self.comp_kg[i] <= 0.0) {
                self.mix.mat_ids[i] = id;
                self.comp_kg[i] = m;
            }
        }
        self.water_kg += slice.water_kg;
        self.heat_j += slice.heat_j;
        self.sync();
        true
    }

    /// Replace `kg` of the component in `slot` with `product_kg` of `to` (used by reactions; the
    /// caller books the reaction in the ledger). Returns false if `to` has no free slot.
    pub fn transmute(&mut self, slot: usize, kg: f64, to: u16, product_kg: f64) -> bool {
        if slot >= 4 || kg > self.comp_kg[slot] + 1e-15 {
            return false;
        }
        let target = (0..4)
            .find(|&i| self.mix.mat_ids[i] == to)
            .or_else(|| {
                if (self.comp_kg[slot] - kg).abs() <= 0.0 {
                    Some(slot)
                } else {
                    (0..4).find(|&i| i != slot && (self.mix.mat_ids[i] == 0 || self.comp_kg[i] <= 0.0))
                }
            });
        let Some(t) = target else {
            return false;
        };
        self.comp_kg[slot] -= kg.min(self.comp_kg[slot]);
        if (t != slot || self.comp_kg[slot] <= 0.0) && self.mix.mat_ids[t] != to {
            self.mix.mat_ids[t] = to;
            self.comp_kg[t] = 0.0;
        }
        self.comp_kg[t] += product_kg;
        self.sync();
        true
    }

    /// Add exact matter of one material (kg), carrying `heat_j` with it.
    pub fn add_material(&mut self, mat_id: u16, kg: f64, heat_j: f64) -> bool {
        let mut slice = PartSlice::default();
        slice.comp[0] = (mat_id, kg);
        slice.heat_j = heat_j;
        self.absorb(&slice)
    }

    /// Tally this part's matter into a per-material inventory.
    pub fn add_to_inventory(&self, inv: &mut Inventory) {
        for i in 0..4 {
            if self.mix.mat_ids[i] != 0 {
                inv.add(self.mix.mat_ids[i], self.comp_kg[i]);
            }
        }
        inv.add(chem::pool::WATER, self.water_kg);
    }

    /// INV-03 validity check.
    pub fn is_valid(&self) -> bool {
        self.mix.is_valid()
            && self.geom.is_valid()
            && self.comp_kg.iter().all(|c| c.is_finite() && *c >= 0.0)
            && self.dry_kg() > 0.0
            && self.water_kg.is_finite()
            && self.water_kg >= 0.0
            && self.heat_j.is_finite()
            && self.heat_j >= 0.0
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
    /// Condition never changes the energy content (that would create energy from nothing); it
    /// changes how matter behaves.
    pub fn effective_props(&self, table: &MaterialTable) -> MaterialProps {
        let mut p = self.mix.effective_props(table);
        // Quench crystallinity + work hardening raise hardness & tensile strength of metals/ceramics.
        if p.hardness_mohs > 0.0 && p.bandgap_ev == 0.0 && p.log10_elec_cond_s_m > 3.0 {
            let harden_boost = 1.0 + 0.55 * self.crystallinity + 0.35 * self.work_hardening;
            p.hardness_mohs = (p.hardness_mohs * harden_boost).min(10.0);
            p.tensile_mpa *= 1.0 + 0.8 * self.crystallinity + 0.4 * self.work_hardening;
        }
        // Molten or softened above the thermal ceiling: behaves as a fluid.
        if self.temp_k >= p.thermal_ceiling_k && p.combustion_mj_kg == 0.0 {
            p.hardness_mohs = 0.0;
            p.brittleness_0_1 = 0.0;
            p.tensile_mpa = 0.0;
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
        // Wet matter conducts heat and electricity better and is softer.
        if self.moisture > 0.05 {
            let m = self.moisture.min(0.9);
            p.thermal_cond_w_mk += 0.6 * m;
            p.log10_elec_cond_s_m = p.log10_elec_cond_s_m.max(-5.3 + 3.0 * (1.0 - m));
            if p.hardness_mohs <= 2.0 {
                p.hardness_mohs *= 1.0 - 0.5 * m;
            }
        }
        p
    }

    /// Specific heat of the whole part (J/kg/K), from base properties.
    pub fn specific_heat_j_kg_k(&self, _table: &MaterialTable) -> f64 {
        self.heat_capacity_j_k() / self.total_kg().max(1e-12)
    }

    /// Sensible heat (J).
    pub fn thermal_energy_j(&self, _table: &MaterialTable) -> f64 {
        self.heat_j
    }

    /// Chemical energy of the dry components (J), from base properties.
    pub fn chemical_energy_j(&self, table: &MaterialTable) -> f64 {
        let mut e = 0.0;
        for i in 0..4 {
            if self.mix.mat_ids[i] != 0 && self.comp_kg[i] > 0.0 {
                e += self.comp_kg[i] * chem::chemical_energy_j_per_kg(&table.get(self.mix.mat_ids[i]).props);
            }
        }
        e
    }

    /// Rescale geometry so its solid volume matches the current dry mass and density.
    pub fn rescale_geometry_to_mass(&mut self, old_dry_kg: f64) {
        let new_dry = self.dry_kg();
        if old_dry_kg <= 0.0 || new_dry <= 0.0 {
            return;
        }
        let s = ((new_dry / old_dry_kg).cbrt() as f32).clamp(1e-3, 1e3);
        self.geom.length_m = (self.geom.length_m * s).max(1e-4);
        self.geom.width_m = (self.geom.width_m * s).max(1e-4);
        self.geom.thickness_m = (self.geom.thickness_m * s).max(1e-4);
        self.geom.hollow_vol_m3 *= s * s * s;
        let m = self.mass_kg.max(1e-5);
        let (l, w, t) = (self.geom.length_m, self.geom.width_m, self.geom.thickness_m);
        self.geom.inertia_diag = [m * (w * w + t * t) / 12.0, m * (l * l + t * t) / 12.0, m * (l * l + w * w) / 12.0];
        for c in &mut self.geom.com_offset_m {
            *c *= s;
        }
    }

    /// Water this part can hold as free liquid (in its hollow), beyond what it absorbs.
    pub fn liquid_capacity_kg(&self) -> f64 {
        f64::from(self.geom.hollow_vol_m3) * 1000.0
    }

    /// Water held as free liquid in the hollow (above an absorption share of 30% of dry mass).
    pub fn free_liquid_kg(&self) -> f64 {
        (self.water_kg - 0.3 * self.dry_kg()).max(0.0)
    }

    /// Exposed surface area (m^2) of the bounding box.
    pub fn surface_area_m2(&self) -> f64 {
        let (l, w, t) = (
            f64::from(self.geom.length_m),
            f64::from(self.geom.width_m),
            f64::from(self.geom.thickness_m),
        );
        2.0 * (l * w + l * t + w * t)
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
        for c in self.comp_kg {
            hasher.write_f64(c);
        }
        hasher.write_f64(self.water_kg);
        hasher.write_f64(self.heat_j);
        hasher.write_u8(u8::from(self.burning));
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
    pub fn can_shelter_person(self) -> bool {
        self.interior_vol_m3 >= 1.0
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f32(self.interior_vol_m3);
        hasher.write_f32(self.rain_shield_0_1);
        hasher.write_f32(self.airtightness_0_1);
        hasher.write_f32(self.insulation_r);
        hasher.write_f32(self.interior_temp_k);
        hasher.write_f32(self.interior_humidity);
    }
}

/// Placement of an assembly inside a particular enclosure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoragePlacement {
    pub enclosure_id: AssemblyId,
    pub placed_tick: u64,
    /// True once this item has been in a usable enclosure since the start of this lean season.
    pub entered_lean_season: bool,
}

/// Every tool, container, shelter, hearth, kiln, machine, or circuit is an AssemblyInstance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssemblyInstance {
    pub instance_id: AssemblyId,
    pub pos: WorldPos,
    pub parts: SmallVec<[PhysicalPart; 1]>,
    pub joints: SmallVec<[PhysicalJoint; 1]>,
    pub grip_point_m: [f32; 3],
    pub creator_id: Option<AgentId>,
    pub created_tick: u64,
    pub marks: Vec<PhysicalMark>,
    pub enclosure: Option<EnclosureMetrics>,
    pub cache: Option<BehaviorCache>,
    /// Person carrying this assembly; its position follows theirs.
    #[serde(default)]
    pub holder: Option<AgentId>,
    /// Simulated time (s) when this assembly was made or gathered.
    #[serde(default)]
    pub created_s: f64,
    /// Simulated time (s) up to which drying, decay and other condition change have been
    /// applied. Cold objects catch up in one step every few minutes rather than every step.
    #[serde(default)]
    pub weathered_s: f64,
    pub storage: Option<StoragePlacement>,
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
            holder: None,
            created_s: 0.0,
            weathered_s: 0.0,
            storage: None,
        }
    }

    pub fn total_mass_kg(&self) -> f64 {
        let part_mass: f64 = self.parts.iter().map(PhysicalPart::total_kg).sum();
        let joint_mass: f64 = self.joints.iter().map(|j| f64::from(j.binding_mass_kg)).sum();
        part_mass + joint_mass
    }

    /// Sum of the outer volumes of the parts, used to conservatively budget storage space.
    pub fn storage_volume_m3(&self) -> f32 {
        self.parts.iter().map(|p| p.geom.length_m * p.geom.width_m * p.geom.thickness_m).sum()
    }

    pub fn total_thermal_energy_j(&self, table: &MaterialTable) -> f64 {
        self.parts.iter().map(|p| p.thermal_energy_j(table)).sum()
    }

    pub fn total_chemical_energy_j(&self, table: &MaterialTable) -> f64 {
        let parts: f64 = self.parts.iter().map(|p| p.chemical_energy_j(table)).sum();
        let joints: f64 = self
            .joints
            .iter()
            .map(|j| {
                (0..4)
                    .filter(|&i| j.binding_mix.mat_ids[i] != 0)
                    .map(|i| {
                        f64::from(j.binding_mass_kg)
                            * f64::from(j.binding_mix.mass_fracs[i])
                            * th_materials::chem::chemical_energy_j_per_kg(&table.get(j.binding_mix.mat_ids[i]).props)
                    })
                    .sum::<f64>()
            })
            .sum();
        parts + joints
    }

    /// Tally all matter (parts and joint bindings) into a per-material inventory.
    pub fn add_to_inventory(&self, inv: &mut Inventory) {
        for p in &self.parts {
            p.add_to_inventory(inv);
        }
        for j in &self.joints {
            for i in 0..4 {
                if j.binding_mix.mat_ids[i] != 0 && j.binding_mix.mass_fracs[i] > 0.0 {
                    inv.add(
                        j.binding_mix.mat_ids[i],
                        f64::from(j.binding_mass_kg) * f64::from(j.binding_mix.mass_fracs[i]),
                    );
                }
            }
        }
    }

    /// Whether any part is burning.
    pub fn is_burning(&self) -> bool {
        self.parts.iter().any(|p| p.burning)
    }

    /// Highest part temperature (K).
    pub fn max_temp_k(&self) -> f32 {
        self.parts.iter().map(|p| p.temp_k).fold(2.7, f32::max)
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
        hasher.write_u64(self.holder.map_or(0, AgentId::raw));
        hasher.write_f64(self.created_s);
        hasher.write_f64(self.weathered_s);
        if let Some(storage) = self.storage {
            hasher.write_u8(1);
            hasher.write_u64(storage.enclosure_id.raw());
            hasher.write_u64(storage.placed_tick);
            hasher.write_u8(u8::from(storage.entered_lean_season));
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
