//! Composable 3D solid/cavity `PhysicalPart` geometry, mechanical/thermal/electrical
//! `PhysicalJoint`s, and `AssemblyInstance` topology (Issue #52 Phase 2, US #18 & #19).
//!
//! Every `PhysicalPart` stores an authoritative 24-element [`MatterSample`] + free/absorbed
//! `water_kg` + sensible `heat_j`, conserving all 24 elements individually (`INV-01`) and energy
//! (`INV-02`) without 4-slot blend limits or 200-row CSV lookups.

use crate::cache::BehaviorCache;
use crate::cavity::CavityState;
use crate::marks::SurfaceMarkGrid;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use soc_core::{AgentId, AssemblyId, CanonicalHasher, Inventory, NUM_ELEMENTS, PartId, SkinZone, WorldPos};
use soc_matter::{
    FRACS_WATER, MaterialMix, MaterialProps, MaterialTable, MatterSample, MicrobePopulation,
    archetype_sample, chem, describe_material_props,
};

/// Primitive 3D solid/cavity shape class of a [`PhysicalPart`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum ShapePrimitive {
    Rod = 0,
    #[default]
    Prism = 1,
    Plate = 2,
    Shell = 3,
    Ellipsoid = 4,
}

/// Local physical contact/attachment surface port on a [`PhysicalPart`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SurfacePort {
    pub local_pos_m: [f32; 3],
    pub normal: [f32; 3],
    pub area_m2: f32,
}

impl SurfacePort {
    pub fn is_valid(&self) -> bool {
        self.local_pos_m.iter().all(|v| v.is_finite())
            && self.normal.iter().all(|v| v.is_finite())
            && self.area_m2.is_finite()
            && self.area_m2 >= 0.0
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        for v in self.local_pos_m {
            h.write_f32(v);
        }
        for v in self.normal {
            h.write_f32(v);
        }
        h.write_f32(self.area_m2);
    }
}

/// Composable 3D convex/cavity geometry of a [`PhysicalPart`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartGeometry {
    #[serde(default)]
    pub shape: ShapePrimitive,
    pub length_m: f32,
    pub width_m: f32,
    pub thickness_m: f32,
    /// Wall thickness (m) for hollow shells/vessels/pipes.
    #[serde(default)]
    pub wall_thickness_m: f32,
    /// 0.0 = straight; > 0 = curved (1 / radius).
    pub curvature_inv_m: f32,
    /// Sharpness: ~0.05 obsidian flake, ~5 honed metal, ~5000 blunt rock. Must be > 0 (INV-03).
    pub edge_radius_um: f32,
    /// Wedge angle in radians: slice vs split vs crush.
    pub bevel_angle_rad: f32,
    /// Surface roughness in micrometres.
    pub roughness_um: f32,
    /// Internal void/cavity volume in m^3 (bowls, pots, crucibles, pipes, domes).
    pub hollow_vol_m3: f32,
    /// Unit vector pointing out of the cavity aperture (`[0, 0, 1]` = upward bowl; `[0, 0, -1]` = roof/dome).
    #[serde(default = "default_up_dir")]
    pub aperture_dir: [f32; 3],
    /// Opening cross-section area (m^2); `0.0` = sealed cavity.
    #[serde(default)]
    pub aperture_area_m2: f32,
    /// Wall permeability/porosity `[0..1]` (raw clay ≈ 0.35, sintered ceramic ≈ 0.02, stone/metal ≈ 0.002).
    #[serde(default)]
    pub porosity_0_1: f32,
    /// 3D local position offset inside parent `AssemblyInstance` frame (m).
    #[serde(default)]
    pub local_offset_m: [f32; 3],
    /// Unit orientation of the part's primary axis inside parent `AssemblyInstance` frame.
    #[serde(default = "default_x_axis")]
    pub local_axis: [f32; 3],
    /// Center of mass relative to main axis (m).
    pub com_offset_m: [f32; 3],
    /// Principal moments of inertia (kg·m^2).
    pub inertia_diag: [f32; 3],
    /// Local physical contact/attachment ports.
    #[serde(default)]
    pub ports: SmallVec<[SurfacePort; 2]>,
}

const fn default_up_dir() -> [f32; 3] {
    [0.0, 0.0, 1.0]
}

const fn default_x_axis() -> [f32; 3] {
    [1.0, 0.0, 0.0]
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
        let ix = m * (w * w + t * t) / 12.0;
        let iy = m * (l * l + t * t) / 12.0;
        let iz = m * (l * l + w * w) / 12.0;
        let shape = if l > 4.0 * w.max(t) {
            ShapePrimitive::Rod
        } else if t < 0.2 * l.min(w) {
            ShapePrimitive::Plate
        } else {
            ShapePrimitive::Prism
        };
        Self {
            shape,
            length_m: l,
            width_m: w,
            thickness_m: t,
            wall_thickness_m: t,
            curvature_inv_m: 0.0,
            edge_radius_um: edge_radius_um.max(0.02),
            bevel_angle_rad: bevel_angle_rad.clamp(0.05, 2.8),
            roughness_um: 50.0,
            hollow_vol_m3: 0.0,
            aperture_dir: [0.0, 0.0, 1.0],
            aperture_area_m2: 0.0,
            porosity_0_1: 0.02,
            local_offset_m: [0.0, 0.0, 0.0],
            local_axis: [1.0, 0.0, 0.0],
            com_offset_m: [l * 0.5, 0.0, 0.0],
            inertia_diag: [ix, iy, iz],
            ports: SmallVec::new(),
        }
    }

    /// Construct a 3D hollow shell primitive (bowl, pot, crucible, pipe, dome).
    #[allow(clippy::too_many_arguments)]
    pub fn shell(
        length_m: f32,
        width_m: f32,
        height_m: f32,
        wall_thickness_m: f32,
        hollow_vol_m3: f32,
        aperture_dir: [f32; 3],
        porosity_0_1: f32,
        mass_kg: f32,
    ) -> Self {
        let mut g = Self::from_box_and_edge(length_m, width_m, height_m, mass_kg, 500.0, 1.4);
        g.shape = ShapePrimitive::Shell;
        g.wall_thickness_m = wall_thickness_m.max(0.001);
        g.hollow_vol_m3 = hollow_vol_m3.max(0.0);
        let mag = (aperture_dir[0] * aperture_dir[0]
            + aperture_dir[1] * aperture_dir[1]
            + aperture_dir[2] * aperture_dir[2])
            .sqrt()
            .max(1e-6);
        g.aperture_dir = [aperture_dir[0] / mag, aperture_dir[1] / mag, aperture_dir[2] / mag];
        g.aperture_area_m2 = (0.65 * length_m * width_m).max(1e-4);
        g.porosity_0_1 = porosity_0_1.clamp(0.0, 1.0);
        g
    }

    /// Construct a conductive/structural 3D rod (wire, shaft, axle, dipole antenna).
    pub fn rod(length_m: f32, diameter_m: f32, mass_kg: f32) -> Self {
        let mut g = Self::from_box_and_edge(length_m, diameter_m, diameter_m, mass_kg, 400.0, 1.5);
        g.shape = ShapePrimitive::Rod;
        g.porosity_0_1 = 0.001;
        g
    }

    pub fn is_valid(&self) -> bool {
        self.length_m.is_finite()
            && self.length_m > 0.0
            && self.width_m.is_finite()
            && self.width_m > 0.0
            && self.thickness_m.is_finite()
            && self.thickness_m > 0.0
            && self.wall_thickness_m.is_finite()
            && self.wall_thickness_m >= 0.0
            && self.curvature_inv_m.is_finite()
            && self.curvature_inv_m >= 0.0
            && self.edge_radius_um.is_finite()
            && self.edge_radius_um > 0.0
            && self.bevel_angle_rad > 0.0
            && self.bevel_angle_rad < std::f32::consts::PI
            && self.roughness_um.is_finite()
            && self.roughness_um >= 0.0
            && self.hollow_vol_m3.is_finite()
            && self.hollow_vol_m3 >= 0.0
            && self.aperture_dir.iter().all(|v| v.is_finite())
            && self.aperture_area_m2.is_finite()
            && self.aperture_area_m2 >= 0.0
            && self.porosity_0_1.is_finite()
            && (0.0..=1.0).contains(&self.porosity_0_1)
            && self.local_offset_m.iter().all(|v| v.is_finite())
            && self.local_axis.iter().all(|v| v.is_finite())
            && self.com_offset_m.iter().all(|v| v.is_finite())
            && self.inertia_diag.iter().all(|v| v.is_finite() && *v >= 0.0)
            && self.ports.iter().all(SurfacePort::is_valid)
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u8(self.shape as u8);
        hasher.write_f32(self.length_m);
        hasher.write_f32(self.width_m);
        hasher.write_f32(self.thickness_m);
        hasher.write_f32(self.wall_thickness_m);
        hasher.write_f32(self.curvature_inv_m);
        hasher.write_f32(self.edge_radius_um);
        hasher.write_f32(self.bevel_angle_rad);
        hasher.write_f32(self.roughness_um);
        hasher.write_f32(self.hollow_vol_m3);
        for v in self.aperture_dir {
            hasher.write_f32(v);
        }
        hasher.write_f32(self.aperture_area_m2);
        hasher.write_f32(self.porosity_0_1);
        for v in self.local_offset_m {
            hasher.write_f32(v);
        }
        for v in self.local_axis {
            hasher.write_f32(v);
        }
        for v in self.com_offset_m {
            hasher.write_f32(v);
        }
        for v in self.inertia_diag {
            hasher.write_f32(v);
        }
        hasher.write_u32(self.ports.len() as u32);
        for port in &self.ports {
            port.hash_into(hasher);
        }
    }
}

/// Non-serialized cached base [`MaterialProps`] derived from `matter`, ignored by `PartialEq`
/// so deserialized and synced parts compare identically while avoiding repeated `derive_props()`.
#[derive(Debug, Clone, Copy, Default)]
struct CachedBaseProps {
    valid: bool,
    matter_sig: u64,
    dry_kg: f64,
    dry_heat_cap_j_k: f64,
    chem_energy_j: f64,
    max_purity: f32,
    props: MaterialProps,
}

impl CachedBaseProps {
    #[inline]
    fn compute_sig(m: &MatterSample) -> u64 {
        let mut h = m.elem_kg[0].to_bits()
            ^ m.elem_kg[1].to_bits().rotate_left(7)
            ^ m.elem_kg[3].to_bits().rotate_left(13)
            ^ m.elem_kg[7].to_bits().rotate_left(19)
            ^ m.elem_kg[14].to_bits().rotate_left(25)
            ^ m.elem_kg[15].to_bits().rotate_left(31);
        h ^= u64::from(m.crystallinity.to_bits()).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h ^= u64::from(m.work_hardening.to_bits()).wrapping_mul(0x517C_C1B7_2722_0A95);
        h ^= u64::from(m.fatigue.to_bits()).wrapping_mul(0x94D0_49BB_1331_11EB);
        h ^= u64::from(m.dopant_carrier.to_bits()).rotate_left(17);
        h ^= u64::from(m.bio_toxin_0_1.to_bits()).rotate_left(29);
        h ^= u64::from(m.bonds.metallic.to_bits()) ^ (u64::from(m.bonds.silicate_glass.to_bits()) << 32);
        h ^= u64::from(m.bonds.carbohydrate.to_bits()) ^ (u64::from(m.bonds.hydrocarbon.to_bits()) << 32);
        h ^= (m.phase as u64) << 56;
        h | 1
    }
}

impl PartialEq for CachedBaseProps {
    #[inline]
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

/// Non-serialized geometric fingerprint for [`AssemblyInstance`] cavity memoization (ignored by `PartialEq`).
#[derive(Debug, Clone, Copy, Default)]
pub struct CavitySig(pub u64);

impl PartialEq for CavitySig {
    #[inline]
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

/// One solid/fluid piece with authoritative 24-element [`MatterSample`], 3D geometry, water,
/// sensible heat, and continuous electromechanical/condition state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhysicalPart {
    pub part_id: PartId,
    /// Authoritative 24-element dry matter composition, bond topology, and microstructure.
    pub matter: MatterSample,
    pub geom: PartGeometry,
    /// Derived: dry solids plus water (kg).
    pub mass_kg: f32,
    /// Derived: `heat_j / heat_capacity`.
    pub temp_k: f32,
    /// Derived: water share of total mass (`0..1`).
    pub moisture: f32,
    pub temp_history: f32,
    /// Mirror of `microbes.load_0_1` for fast property & sensory reads.
    pub microbe_load: f32,
    /// Authoritative surface/internal continuous-genome microbial colony (spoilage, fermentation, pathogens).
    #[serde(default)]
    pub microbes: MicrobePopulation,
    pub chem_change: f32,
    /// Authoritative absorbed or contained water (`H2O`) in kg.
    pub water_kg: f64,
    /// Authoritative sensible heat `C * T` in joules.
    pub heat_j: f64,
    /// True while a combustible component is actively oxidizing/burning.
    pub burning: bool,
    /// Stored electric charge (Coulombs) for capacitive/MNA coupling.
    #[serde(default)]
    pub electric_charge_c: f64,
    /// Rotational angular velocity about primary axle/shaft axis (rad/s).
    #[serde(default)]
    pub angular_vel_rad_s: f64,
    /// Magnetic flux linkage (Weber) for Faraday induction / dynamo coupling.
    #[serde(default)]
    pub magnetic_flux_wb: f64,
    /// Last solved nodal voltage (V) from the passive MNA solver (observer/diagnostic + transient).
    #[serde(default)]
    pub node_voltage_v: f32,
    /// Internal cache of `self.matter.derive_props()`, refreshed on every `sync()`.
    #[serde(skip)]
    cached_base: CachedBaseProps,
}

/// A conserved slice of matter removed from a [`PhysicalPart`]: exact 24-element matter, water, and heat.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PartSlice {
    pub matter: MatterSample,
    pub water_kg: f64,
    pub heat_j: f64,
}

impl PartSlice {
    pub fn dry_kg(&self) -> f64 {
        self.matter.total_kg()
    }
}

impl PhysicalPart {
    /// Primary constructor from an authoritative 24-element [`MatterSample`], liquid water, and 3D geometry.
    pub fn from_matter(
        part_id: PartId,
        mut matter: MatterSample,
        water_kg: f64,
        geom: PartGeometry,
    ) -> Self {
        let t0 = matter.temp_k();
        let w = water_kg.max(0.0);
        let heat_j = matter.enthalpy_j + w * chem::WATER_SPECIFIC_HEAT * t0;
        matter.enthalpy_j = matter.heat_capacity_j_k() * t0;
        let mut p = Self {
            part_id,
            matter,
            geom,
            mass_kg: 0.0,
            temp_k: t0.max(2.7) as f32,
            moisture: 0.0,
            temp_history: 0.0,
            microbe_load: 0.0,
            microbes: MicrobePopulation::default(),
            chem_change: 0.0,
            water_kg: w,
            heat_j,
            burning: false,
            electric_charge_c: 0.0,
            angular_vel_rad_s: 0.0,
            magnetic_flux_wb: 0.0,
            node_voltage_v: 0.0,
            cached_base: CachedBaseProps::default(),
        };
        p.sync();
        p
    }

    /// Construct from a legacy `MaterialMix` archetype blend, converting immediately into exact 24-element [`MatterSample`].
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

    /// Construct from up to 4 raw archetype components, immediately merging into an authoritative 24-element [`MatterSample`].
    pub fn from_components(
        part_id: PartId,
        mat_ids: [u16; 4],
        comp_kg: [f64; 4],
        water_kg: f64,
        mut geom: PartGeometry,
        temp_k: f32,
    ) -> Self {
        let t = f64::from(temp_k.max(2.7));
        let mut matter = MatterSample::default();
        let mut initialized = false;
        let mut has_raw_clay = false;
        for i in 0..4 {
            if mat_ids[i] != 0 && comp_kg[i] > 0.0 {
                if mat_ids[i] == 8 {
                    has_raw_clay = true;
                }
                let s = archetype_sample(mat_ids[i], comp_kg[i], t);
                if !initialized {
                    matter = s;
                    initialized = true;
                } else {
                    matter.merge_from(&s);
                }
            }
        }
        if has_raw_clay && geom.porosity_0_1 < 0.25 {
            geom.porosity_0_1 = 0.35;
        }
        Self::from_matter(part_id, matter, water_kg, geom)
    }

    #[inline]
    pub fn dry_kg(&self) -> f64 {
        self.matter.total_kg()
    }

    #[inline]
    pub fn total_kg(&self) -> f64 {
        self.dry_kg() + self.water_kg
    }

    #[inline]
    pub fn heat_capacity_j_k(&self) -> f64 {
        let dry_c = if self.cached_base.valid {
            self.cached_base.dry_heat_cap_j_k
        } else {
            self.matter.heat_capacity_j_k()
        };
        (dry_c + self.water_kg * chem::WATER_SPECIFIC_HEAT).max(1e-9)
    }

    /// Rotational kinetic energy stored in this part (`0.5 * I_axis * omega^2`, J).
    #[inline]
    pub fn rotational_energy_j(&self) -> f64 {
        let i_axis = f64::from(self.geom.inertia_diag[2].max(1e-6));
        0.5 * i_axis * self.angular_vel_rad_s * self.angular_vel_rad_s
    }

    /// Capacitive electrostatic energy stored on this part (J).
    #[inline]
    pub fn electrostatic_energy_j(&self) -> f64 {
        // Self-capacitance of a macroscopic object ~ 10 pF * L_m (bounded safely for stability).
        let cap_f = (f64::from(self.geom.length_m.max(0.01)) * 1e-10).max(1e-12);
        0.5 * self.electric_charge_c * self.electric_charge_c / cap_f
    }

    /// Refresh derived temperature, mass, moisture, and matter enthalpy view from authoritative stores.
    pub fn sync(&mut self) {
        for x in &mut self.matter.elem_kg {
            if *x < 0.0 {
                *x = 0.0;
            }
        }
        let sig = CachedBaseProps::compute_sig(&self.matter);
        if !self.cached_base.valid || self.cached_base.matter_sig != sig {
            let dry_kg = self.matter.total_kg();
            let dry_heat_cap_j_k = self.matter.heat_capacity_j_k();
            let chem_energy_j = self.matter.chemical_energy_j();
            let max_purity = if dry_kg > 1e-15 {
                let max_el = self.matter.elem_kg.iter().copied().fold(0.0f64, f64::max);
                (max_el / dry_kg).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            self.cached_base = CachedBaseProps {
                valid: true,
                matter_sig: sig,
                dry_kg,
                dry_heat_cap_j_k,
                chem_energy_j,
                max_purity,
                props: self.matter.derive_props(),
            };
        }
        self.water_kg = self.water_kg.max(0.0);
        let total = self.cached_base.dry_kg + self.water_kg;
        self.mass_kg = total as f32;
        self.moisture = if total > 0.0 {
            (self.water_kg / total).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        self.microbe_load = self.microbes.load_0_1;
        self.heat_j = self.heat_j.max(0.0);
        let c_tot = (self.cached_base.dry_heat_cap_j_k + self.water_kg * chem::WATER_SPECIFIC_HEAT).max(1e-9);
        let t = (self.heat_j / c_tot).max(2.7);
        self.temp_k = t as f32;
        self.matter.enthalpy_j = self.cached_base.dry_heat_cap_j_k * t;
    }

    /// Ultra-fast 3 ns thermal-only refresh when only `heat_j` changed (skips elemental checks & `derive_props`).
    #[inline]
    pub fn sync_thermal(&mut self) {
        if !self.cached_base.valid {
            self.sync();
            return;
        }
        self.heat_j = self.heat_j.max(0.0);
        let c_tot = (self.cached_base.dry_heat_cap_j_k + self.water_kg * chem::WATER_SPECIFIC_HEAT).max(1e-9);
        let t = (self.heat_j / c_tot).max(2.7);
        self.temp_k = t as f32;
        self.matter.enthalpy_j = self.cached_base.dry_heat_cap_j_k * t;
    }

    /// Cached dry mass (kg) when synced; falls back to exact sum if not yet synced.
    #[inline]
    pub fn cached_dry_kg(&self) -> f64 {
        if self.cached_base.valid {
            self.cached_base.dry_kg
        } else {
            self.matter.total_kg()
        }
    }

    /// Pre-derived base material properties from `self.matter` (O(1) cached copy).
    #[inline]
    pub fn base_props(&self) -> MaterialProps {
        if self.cached_base.valid {
            self.cached_base.props
        } else {
            self.matter.derive_props()
        }
    }

    #[inline]
    pub fn add_heat(&mut self, q_j: f64) {
        self.heat_j = (self.heat_j + q_j).max(0.0);
        self.sync_thermal();
    }

    /// Remove an exact fraction `frac` of dry matter, water, and sensible heat.
    pub fn take_fraction(&mut self, frac: f64) -> PartSlice {
        let f = frac.clamp(0.0, 1.0);
        let matter = self.matter.split_fraction(f);
        let w = if f >= 1.0 { self.water_kg } else { self.water_kg * f };
        self.water_kg -= w;
        let h = if f >= 1.0 { self.heat_j } else { self.heat_j * f };
        self.heat_j -= h;
        self.sync();
        PartSlice {
            matter,
            water_kg: w,
            heat_j: h,
        }
    }

    /// Merge a conserved [`PartSlice`] into this part (no slot count limit!).
    pub fn absorb(&mut self, slice: &PartSlice) -> bool {
        if self.dry_kg() <= 1e-15 {
            self.matter = slice.matter;
        } else {
            self.matter.merge_from(&slice.matter);
        }
        self.water_kg += slice.water_kg.max(0.0);
        self.heat_j += slice.heat_j.max(0.0);
        self.sync();
        true
    }

    /// Tally all 24 elements (dry matter + water) into the authoritative elemental inventory.
    pub fn add_to_inventory(&self, inv: &mut Inventory) {
        self.matter.add_to_inventory(inv);
        inv.add_scaled_elements(&FRACS_WATER, self.water_kg);
    }

    /// Continuous physics-derived properties modulated by moisture, melting, microbes, and cooking.
    pub fn props(&self) -> MaterialProps {
        let mut p = if self.cached_base.valid {
            self.cached_base.props
        } else {
            self.matter.derive_props()
        };
        // Molten non-combustible solid above melting point behaves as liquid.
        if self.temp_k >= p.thermal_ceiling_k && p.combustion_mj_kg == 0.0 {
            p.hardness_mohs = 0.0;
            p.brittleness_0_1 = 0.0;
            p.tensile_mpa = 0.0;
        }
        // Microbial spoilage degrades edible bio_utility toward toxic.
        if self.microbe_load > 0.05 {
            let spoil_penalty = (self.microbe_load * 0.85).min(1.6);
            p.bio_utility = (p.bio_utility - spoil_penalty).clamp(-1.0, 1.0);
        }
        // Cooking (heat-driven chem_change on clean edible food) raises digestibility/bio_utility.
        if p.bio_utility > 0.2 && self.temp_history > 0.5 && self.microbe_load < 0.2 {
            p.bio_utility = (p.bio_utility + 0.35 * self.chem_change).clamp(-1.0, 0.98);
        }
        // Wet matter conducts heat & ionic electricity better and softens porous earths.
        if self.moisture > 0.05 {
            let m = self.moisture.min(0.9);
            p.thermal_cond_w_mk += 0.6 * m;
            p.log10_elec_cond_s_m = p.log10_elec_cond_s_m.max(-5.3 + 3.0 * (1.0 - m));
            if p.hardness_mohs <= 2.2 {
                p.hardness_mohs *= 1.0 - 0.5 * m;
            }
        }
        p
    }

    /// Convenience alias compatible with callers passing `&MaterialTable`.
    #[inline]
    pub fn effective_props(&self, _table: &MaterialTable) -> MaterialProps {
        self.props()
    }

    #[inline]
    pub fn specific_heat_j_kg_k(&self, _table: &MaterialTable) -> f64 {
        self.heat_capacity_j_k() / self.total_kg().max(1e-12)
    }

    #[inline]
    pub fn thermal_energy_j(&self, _table: &MaterialTable) -> f64 {
        self.heat_j
    }

    #[inline]
    pub fn chemical_energy_j(&self, _table: &MaterialTable) -> f64 {
        if self.cached_base.valid {
            self.cached_base.chem_energy_j
        } else {
            self.matter.chemical_energy_j()
        }
    }

    /// Highest elemental purity fraction in this solid (used for observer telemetry `max_solid_purity`).
    #[inline]
    pub fn max_purity(&self) -> f32 {
        if self.cached_base.valid {
            return self.cached_base.max_purity;
        }
        let dry = self.dry_kg();
        if dry <= 1e-15 {
            return 0.0;
        }
        let max_el = self.matter.elem_kg.iter().copied().fold(0.0f64, f64::max);
        (max_el / dry).clamp(0.0, 1.0) as f32
    }

    /// Quantized elemental + bond signature hash for observer telemetry `unique_mix_hashes_created`.
    pub fn physical_hash(&self) -> u64 {
        let mut h = CanonicalHasher::new();
        let dry = self.dry_kg().max(1e-15);
        for i in 0..NUM_ELEMENTS {
            let q = ((self.matter.elem_kg[i] / dry) * 50.0).round() as u16;
            h.write_u16(q);
        }
        h.write_u16((self.matter.bonds.metallic * 20.0).round() as u16);
        h.write_u16((self.matter.bonds.silicate_glass * 20.0).round() as u16);
        h.write_u16((self.matter.bonds.hydrocarbon * 20.0).round() as u16);
        let bytes = h.finalize();
        u64::from_le_bytes(bytes[0..8].try_into().unwrap_or([0; 8]))
    }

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
        self.geom.inertia_diag = [
            m * (w * w + t * t) / 12.0,
            m * (l * l + t * t) / 12.0,
            m * (l * l + w * w) / 12.0,
        ];
        for c in &mut self.geom.com_offset_m {
            *c *= s;
        }
    }

    /// Free liquid water capacity (kg) from geometry + aperture orientation + wall porosity.
    pub fn liquid_capacity_kg(&self) -> f64 {
        if self.geom.hollow_vol_m3 <= 0.0 || self.geom.aperture_dir[2] <= 0.25 || self.geom.porosity_0_1 >= 0.25 {
            return 0.0;
        }
        let seal = f64::from((1.0 - self.geom.porosity_0_1).clamp(0.0, 1.0));
        f64::from(self.geom.hollow_vol_m3) * 1000.0 * seal
    }

    pub fn free_liquid_kg(&self) -> f64 {
        (self.water_kg - 0.3 * self.dry_kg()).max(0.0)
    }

    pub fn surface_area_m2(&self) -> f64 {
        let (l, w, t) = (
            f64::from(self.geom.length_m),
            f64::from(self.geom.width_m),
            f64::from(self.geom.thickness_m),
        );
        2.0 * (l * w + l * t + w * t)
    }

    pub fn is_valid(&self) -> bool {
        self.matter.is_valid()
            && self.geom.is_valid()
            && self.dry_kg() > 0.0
            && self.water_kg.is_finite()
            && self.water_kg >= 0.0
            && self.heat_j.is_finite()
            && self.heat_j >= 0.0
            && self.mass_kg.is_finite()
            && self.mass_kg >= 0.0
            && self.temp_k.is_finite()
            && self.temp_k >= 2.7
            && (0.0..=1.0).contains(&self.moisture)
            && self.temp_history.is_finite()
            && self.temp_history >= 0.0
            && self.microbe_load.is_finite()
            && self.microbe_load >= 0.0
            && self.microbes.is_valid()
            && (0.0..=1.0).contains(&self.chem_change)
            && self.electric_charge_c.is_finite()
            && self.angular_vel_rad_s.is_finite()
            && self.magnetic_flux_wb.is_finite()
            && self.node_voltage_v.is_finite()
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u64(self.part_id.raw());
        self.matter.hash_into(hasher);
        self.geom.hash_into(hasher);
        hasher.write_f32(self.mass_kg);
        hasher.write_f32(self.temp_k);
        hasher.write_f32(self.moisture);
        hasher.write_f32(self.temp_history);
        hasher.write_f32(self.microbe_load);
        self.microbes.hash_into(hasher);
        hasher.write_f32(self.chem_change);
        hasher.write_f64(self.water_kg);
        hasher.write_f64(self.heat_j);
        hasher.write_u8(u8::from(self.burning));
        hasher.write_f64(self.electric_charge_c);
        hasher.write_f64(self.angular_vel_rad_s);
        hasher.write_f64(self.magnetic_flux_wb);
        hasher.write_f32(self.node_voltage_v);
    }
}

/// Mechanical degree-of-freedom class of a [`PhysicalJoint`].
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub enum JointDof {
    #[default]
    Rigid,
    Revolute { axis: [f32; 3] },
    Sliding { axis: [f32; 3] },
    FlexibleWrap,
}

impl JointDof {
    pub fn is_valid(&self) -> bool {
        match *self {
            Self::Rigid | Self::FlexibleWrap => true,
            Self::Revolute { axis } | Self::Sliding { axis } => axis.iter().all(|v| v.is_finite()),
        }
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        match *self {
            Self::Rigid => h.write_u8(0),
            Self::Revolute { axis } => {
                h.write_u8(1);
                for v in axis { h.write_f32(v); }
            }
            Self::Sliding { axis } => {
                h.write_u8(2);
                for v in axis { h.write_f32(v); }
            }
            Self::FlexibleWrap => h.write_u8(3),
        }
    }
}

/// Load-bearing, thermally conductive, and electrically conductive joint linking two parts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhysicalJoint {
    pub part_a_idx: u16,
    pub part_b_idx: u16,
    #[serde(default)]
    pub dof: JointDof,
    /// Conserved 24-element binding/solder/cordage/mortar matter at the joint.
    pub binding_matter: MatterSample,
    pub contact_area_m2: f32,
    pub tensile_limit_n: f32,
    pub shear_limit_n: f32,
    pub torque_limit_nm: f32,
    pub tightness_0_1: f32,
}

impl PhysicalJoint {
    pub fn rigid(part_a_idx: u16, part_b_idx: u16, binding_matter: MatterSample, tightness_0_1: f32) -> Self {
        let p = binding_matter.derive_props();
        let m = binding_matter.total_kg() as f32;
        let strength = (p.tensile_mpa.max(2.0) * (0.002 + 0.02 * m) * 500.0 * tightness_0_1.max(0.1)).max(50.0);
        Self {
            part_a_idx,
            part_b_idx,
            dof: JointDof::Rigid,
            binding_matter,
            contact_area_m2: (0.0005 + 0.01 * m).clamp(1e-5, 0.5),
            tensile_limit_n: strength,
            shear_limit_n: strength * 0.85,
            torque_limit_nm: strength * 0.12,
            tightness_0_1: tightness_0_1.clamp(0.0, 1.0),
        }
    }

    pub fn revolute(
        part_a_idx: u16,
        part_b_idx: u16,
        axis: [f32; 3],
        binding_matter: MatterSample,
        tightness_0_1: f32,
    ) -> Self {
        let mut j = Self::rigid(part_a_idx, part_b_idx, binding_matter, tightness_0_1);
        j.dof = JointDof::Revolute { axis };
        j
    }

    #[inline]
    pub fn binding_mass_kg(&self) -> f64 {
        self.binding_matter.total_kg()
    }

    /// Derived thermal conductance (W/K) across the joint interface from contact area, tightness,
    /// roughness, and thermal conductivities of both parts + binding.
    pub fn thermal_conductance_w_k(&self, a: &PhysicalPart, b: &PhysicalPart) -> f64 {
        let ka = f64::from(a.props().thermal_cond_w_mk).max(0.02);
        let kb = f64::from(b.props().thermal_cond_w_mk).max(0.02);
        let k_eff = 2.0 * ka * kb / (ka + kb);
        let gap_m = 0.002 + 0.015 * f64::from(1.0 - self.tightness_0_1)
            + 1e-6 * f64::from(a.geom.roughness_um + b.geom.roughness_um);
        (k_eff * f64::from(self.contact_area_m2.max(1e-5)) / gap_m).clamp(1e-4, 500.0)
    }

    /// Derived electrical conductance (Siemens) across the joint from contact area, tightness,
    /// and harmonic series conductivity of both parts + conductive/ionic binding.
    pub fn electrical_conductance_s(&self, a: &PhysicalPart, b: &PhysicalPart) -> f64 {
        let pa = a.props();
        let pb = b.props();
        let sig_a = 10.0f64.powf(f64::from(pa.log10_elec_cond_s_m.clamp(-16.0, 8.5)));
        let sig_b = 10.0f64.powf(f64::from(pb.log10_elec_cond_s_m.clamp(-16.0, 8.5)));
        let sig_eff = (sig_a * sig_b) / (sig_a + sig_b).max(1e-30);
        let path_m = (0.5 * f64::from(a.geom.length_m + b.geom.length_m)).max(0.005);
        let contact_area = f64::from(
            self.contact_area_m2
                .min(a.geom.width_m * a.geom.thickness_m)
                .min(b.geom.width_m * b.geom.thickness_m)
                .max(1e-7),
        );
        let contact_scale = f64::from(self.tightness_0_1).max(0.05);
        (sig_eff * contact_area * contact_scale / path_m).clamp(1e-18, 1e6)
    }

    pub fn is_valid(&self, part_count: usize) -> bool {
        (self.part_a_idx as usize) < part_count
            && (self.part_b_idx as usize) < part_count
            && self.part_a_idx != self.part_b_idx
            && self.dof.is_valid()
            && self.binding_matter.is_valid()
            && self.contact_area_m2.is_finite()
            && self.contact_area_m2 >= 0.0
            && self.tensile_limit_n.is_finite()
            && self.tensile_limit_n >= 0.0
            && self.shear_limit_n.is_finite()
            && self.shear_limit_n >= 0.0
            && self.torque_limit_nm.is_finite()
            && self.torque_limit_nm >= 0.0
            && (0.0..=1.0).contains(&self.tightness_0_1)
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u16(self.part_a_idx);
        hasher.write_u16(self.part_b_idx);
        self.dof.hash_into(hasher);
        self.binding_matter.hash_into(hasher);
        hasher.write_f32(self.contact_area_m2);
        hasher.write_f32(self.tensile_limit_n);
        hasher.write_f32(self.shear_limit_n);
        hasher.write_f32(self.torque_limit_nm);
        hasher.write_f32(self.tightness_0_1);
    }
}

/// Every tool, vessel, shelter, hearth, kiln, wheel, battery, transistor, or antenna is an
/// `AssemblyInstance` of composable 3D `PhysicalPart`s and `PhysicalJoint`s.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssemblyInstance {
    pub instance_id: AssemblyId,
    pub pos: WorldPos,
    pub parts: SmallVec<[PhysicalPart; 1]>,
    pub joints: SmallVec<[PhysicalJoint; 1]>,
    pub grip_point_m: [f32; 3],
    pub creator_id: Option<AgentId>,
    pub created_tick: u64,
    /// Pure physical 16×16 surface-mark grid (incised grooves & mineral pigment; ZERO bincode structs!).
    pub surface_marks: Option<Box<SurfaceMarkGrid>>,
    /// Geometrically derived 3D cavity/enclosure state (flood-fill / hollow shell; replaces `EnclosureMetrics`).
    pub cavity: Option<CavityState>,
    /// Pure internal solver memoization over unchanged linear/digital sub-islands (no leaked names).
    pub cache: Option<BehaviorCache>,
    /// Person carrying this assembly in hand; held items NEVER count as worn `SkinZone` garments.
    #[serde(default)]
    pub holder: Option<AgentId>,
    /// Person physically wearing this assembly attached to a [`SkinZone`] (`AttachDetachBody`, US #26).
    #[serde(default)]
    pub worn_by: Option<(AgentId, SkinZone)>,
    /// Simulated time (s) when this assembly was made or gathered.
    #[serde(default)]
    pub created_s: f64,
    /// Simulated time (s) up to which weathering/condition change has been applied.
    #[serde(default)]
    pub weathered_s: f64,
    /// Structural integrity `[0..1]` (`1.0` = sound, `<= 0.15` = ruined/collapsed shelter).
    #[serde(default = "default_one_f32")]
    pub structural_condition_0_1: f32,
    /// Non-serialized geometric fingerprint for `cavity` memoization (invalidated automatically on any part/joint change).
    #[serde(skip)]
    pub cavity_sig: CavitySig,
}

const fn default_one_f32() -> f32 {
    1.0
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
            surface_marks: None,
            cavity: None,
            cache: None,
            holder: None,
            worn_by: None,
            created_s: 0.0,
            weathered_s: 0.0,
            structural_condition_0_1: 1.0,
            cavity_sig: CavitySig(0),
        }
    }

    /// Fast deterministic non-zero fingerprint of geometry, porosity, mass, and joints affecting 3D flood-fill cavity.
    #[inline]
    pub fn cavity_geom_sig(&self) -> u64 {
        let mut h: u64 = 0x9E37_79B9_7F4A_7C15 ^ ((self.parts.len() as u64) << 32) ^ (self.joints.len() as u64);
        let mix = |acc: &mut u64, v: u64| {
            *acc = acc.wrapping_mul(0x517C_C1B7_2722_0A95).wrapping_add(v ^ (v >> 27));
        };
        for p in &self.parts {
            mix(&mut h, u64::from(p.geom.length_m.to_bits()));
            mix(&mut h, u64::from(p.geom.width_m.to_bits()));
            mix(&mut h, u64::from(p.geom.thickness_m.to_bits()));
            mix(&mut h, u64::from(p.geom.hollow_vol_m3.to_bits()));
            mix(&mut h, u64::from(p.geom.porosity_0_1.to_bits()));
            mix(&mut h, u64::from(p.geom.aperture_dir[2].to_bits()));
            mix(&mut h, u64::from(p.geom.local_offset_m[0].to_bits()));
            mix(&mut h, u64::from(p.geom.local_offset_m[1].to_bits()));
            mix(&mut h, u64::from(p.geom.local_offset_m[2].to_bits()));
        }
        for j in &self.joints {
            mix(&mut h, u64::from(j.tightness_0_1.to_bits()));
        }
        h | 1
    }

    pub fn total_mass_kg(&self) -> f64 {
        let part_mass: f64 = self.parts.iter().map(PhysicalPart::total_kg).sum();
        let joint_mass: f64 = self.joints.iter().map(PhysicalJoint::binding_mass_kg).sum();
        part_mass + joint_mass
    }

    /// Whether this assembly is physically held in hand OR attached to a body `SkinZone`.
    #[inline]
    pub fn is_carried_or_worn(&self) -> bool {
        self.holder.is_some() || self.worn_by.is_some()
    }

    /// Agent currently holding or wearing this assembly, if any.
    #[inline]
    pub fn owner_agent(&self) -> Option<AgentId> {
        self.holder.or_else(|| self.worn_by.map(|(a, _)| a))
    }

    /// Hydraulic barrier height (m) presented by a grounded, low-porosity solid structure (enables damming!).
    pub fn hydraulic_obstruction_m(&self) -> f32 {
        if self.is_carried_or_worn() {
            return 0.0;
        }
        let solid_mass = self.total_mass_kg() as f32;
        if solid_mass < 25.0 {
            return 0.0;
        }
        let mut h = 0.0f32;
        let mut seal_sum = 0.0f32;
        for p in &self.parts {
            let props = p.props();
            if props.hardness_mohs >= 1.5 && p.geom.porosity_0_1 < 0.3 {
                h = h.max(p.geom.thickness_m.max(p.geom.width_m));
                seal_sum += (1.0 - p.geom.porosity_0_1) * p.mass_kg;
            }
        }
        let seal = (seal_sum / solid_mass.max(1.0)).clamp(0.0, 1.0);
        // Scale barrier height smoothly with mass & solid wall height so rock/clay/wood dams actually hold water!
        (h * seal * (solid_mass / 100.0).clamp(0.25, 3.0)).clamp(0.0, 8.0)
    }

    pub fn storage_volume_m3(&self) -> f32 {
        self.parts
            .iter()
            .map(|p| p.geom.length_m * p.geom.width_m * p.geom.thickness_m)
            .sum()
    }

    pub fn total_thermal_energy_j(&self, table: &MaterialTable) -> f64 {
        let parts: f64 = self.parts.iter().map(|p| p.thermal_energy_j(table)).sum();
        let joints: f64 = self.joints.iter().map(|j| j.binding_matter.enthalpy_j).sum();
        let kin: f64 = self.parts.iter().map(PhysicalPart::rotational_energy_j).sum();
        let elec: f64 = self.parts.iter().map(PhysicalPart::electrostatic_energy_j).sum();
        parts + joints + kin + elec
    }

    pub fn total_chemical_energy_j(&self, table: &MaterialTable) -> f64 {
        let parts: f64 = self.parts.iter().map(|p| p.chemical_energy_j(table)).sum();
        let joints: f64 = self.joints.iter().map(|j| j.binding_matter.chemical_energy_j()).sum();
        parts + joints
    }

    pub fn add_to_inventory(&self, inv: &mut Inventory) {
        for p in &self.parts {
            p.add_to_inventory(inv);
        }
        for j in &self.joints {
            j.binding_matter.add_to_inventory(inv);
        }
    }

    pub fn is_burning(&self) -> bool {
        self.parts.iter().any(|p| p.burning)
    }

    pub fn max_temp_k(&self) -> f32 {
        self.parts.iter().map(|p| p.temp_k).fold(2.7, f32::max)
    }

    pub fn primary_part(&self) -> Option<&PhysicalPart> {
        self.parts.first()
    }

    /// True when structural degradation has collapsed this built assembly into a non-operational ruin.
    #[inline]
    pub fn is_ruined(&self) -> bool {
        self.structural_condition_0_1 <= 0.15
    }

    pub fn is_valid(&self) -> bool {
        self.pos.is_valid()
            && !self.parts.is_empty()
            && self.parts.iter().all(PhysicalPart::is_valid)
            && self.joints.iter().all(|j| j.is_valid(self.parts.len()))
            && self.grip_point_m.iter().all(|v| v.is_finite())
            && self.structural_condition_0_1.is_finite()
            && (0.0..=1.0).contains(&self.structural_condition_0_1)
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
        if let Some(m) = &self.surface_marks {
            hasher.write_u8(1);
            m.hash_into(hasher);
        } else {
            hasher.write_u8(0);
        }
        if let Some(cav) = &self.cavity {
            hasher.write_u8(1);
            cav.hash_into(hasher);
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
        match self.worn_by {
            Some((a, z)) => {
                hasher.write_u8(1);
                hasher.write_u64(a.raw());
                hasher.write_u8(z as u8);
            }
            None => hasher.write_u8(0),
        }
        hasher.write_f64(self.created_s);
        hasher.write_f64(self.weathered_s);
        hasher.write_f32(self.structural_condition_0_1);
    }
}

/// Observer-only plain description built strictly from physical properties & geometry (zero leaked tech names).
pub fn describe_assembly(assembly: &AssemblyInstance, _table: &MaterialTable) -> String {
    let Some(primary) = assembly.primary_part() else {
        return "empty assembly".to_string();
    };
    let props = primary.props();
    let mat_desc = describe_material_props(&props);

    if let Some(cav) = &assembly.cavity {
        if cav.can_shelter_person() {
            let thermal_adj = if cav.interior_temp_k > 400.0 {
                "heated "
            } else if cav.insulation_r > 0.8 {
                "insulated "
            } else {
                ""
            };
            return format!(
                "enclosed {thermal_adj}{mat_desc} cavity ({:.1} m³, {} parts)",
                cav.interior_vol_m3,
                assembly.parts.len()
            );
        } else if cav.holds_liquid() {
            return format!("hollow {mat_desc} vessel ({:.2} L)", cav.liquid_capacity_m3 * 1000.0);
        }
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
    if assembly.surface_marks.as_ref().is_some_and(|m| m.has_visible_marks()) {
        shape_desc.push("marked");
    }
    if shape_desc.is_empty() {
        mat_desc
    } else {
        format!("{} {}", shape_desc.join(" "), mat_desc)
    }
}

/// Weather grounded built structures against storm winds, flooding, heavy snow load, fire/lava,
/// and slow age/neglect. Durability scales physically with part hardness, tensile strength, and
/// low porosity (stone/brick/metal outlasts thatch/untreated wood by ~5×).
/// Returns the structural damage delta applied (`>= 0`).
#[allow(clippy::too_many_arguments)]
pub fn step_structural_weathering(
    asm: &mut AssemblyInstance,
    wind_m_s: f32,
    flood_depth_m: f32,
    lava_kg: f64,
    snowpack_kg: f64,
    fire_temp_k: f32,
    patch_area_m2: f64,
    dt_s: f64,
) -> f32 {
    if dt_s <= 0.0 || asm.is_carried_or_worn() || asm.structural_condition_0_1 <= 0.0 {
        return 0.0;
    }
    let is_built_structure = asm.parts.len() >= 2
        || asm.cavity.as_ref().is_some_and(CavityState::can_shelter_person);
    if !is_built_structure {
        return 0.0;
    }

    // Physical material durability derived directly from parts' cached Mohs hardness, tensile strength & porosity.
    let mut dur_sum = 0.0f32;
    let mut mass_sum = 0.0f32;
    for p in &asm.parts {
        let props = p.base_props();
        let m = p.mass_kg.max(0.05);
        let d = (0.4 + 0.55 * props.hardness_mohs + 0.02 * props.tensile_mpa.min(120.0))
            * (1.0 - 0.5 * p.geom.porosity_0_1).clamp(0.4, 1.0);
        dur_sum += d * m;
        mass_sum += m;
    }
    let durability = (dur_sum / mass_sum.max(0.05)).clamp(0.5, 6.0);
    let dt_days = (dt_s / 86_400.0) as f32;

    let storm_wear = ((wind_m_s - 9.0).max(0.0) * 0.014) * dt_days / durability;
    let flood_wear = ((flood_depth_m - 0.18).max(0.0) * 0.12) * dt_days / durability;
    let snow_load_kg_m2 = (snowpack_kg / patch_area_m2.max(1.0)) as f32;
    let frost_wear = ((snow_load_kg_m2 - 80.0).max(0.0) * 0.0005) * dt_days / durability;
    let fire_wear = if fire_temp_k > 600.0 {
        ((fire_temp_k - 600.0) / 500.0).min(2.0) * 0.30 * dt_days / durability.min(3.5)
    } else {
        0.0
    };
    let lava_wear = if lava_kg > 10.0 {
        0.85 * dt_days
    } else {
        0.0
    };
    let age_wear = 0.0012 * dt_days / durability;

    let total_wear = (storm_wear + flood_wear + frost_wear + fire_wear + lava_wear + age_wear)
        .clamp(0.0, asm.structural_condition_0_1);
    if total_wear > 0.0 {
        asm.structural_condition_0_1 = (asm.structural_condition_0_1 - total_wear).max(0.0);
        for j in &mut asm.joints {
            j.tightness_0_1 = (j.tightness_0_1 - total_wear * 0.35).clamp(0.05, 1.0);
        }
    }
    total_wear
}

/// Physically repair a weathered or ruined `AssemblyInstance` by transferring a conserved fraction
/// of a solid `repair_part` onto the structure (exact 24-element & thermal conservation, `0 µg / 0 µJ`).
/// Returns the restored `structural_condition_0_1` gain.
pub fn repair_assembly_with_part(
    asm: &mut AssemblyInstance,
    repair_part: &mut PhysicalPart,
    fraction: f64,
    next_part_id: PartId,
) -> f32 {
    let frac = fraction.clamp(0.0, 0.95);
    if frac <= 1e-4 || repair_part.dry_kg() <= 1e-4 || asm.structural_condition_0_1 >= 1.0 {
        return 0.0;
    }
    let old_dry = repair_part.dry_kg();
    let slice = repair_part.take_fraction(frac);
    let slice_kg = slice.matter.total_kg() + slice.water_kg;
    if slice_kg <= 1e-6 {
        return 0.0;
    }
    if asm.parts.len() < 16 {
        let mut patch_part = PhysicalPart::from_matter(
            next_part_id,
            slice.matter,
            slice.water_kg,
            repair_part.geom.clone(),
        );
        patch_part.heat_j = slice.heat_j;
        patch_part.sync();
        patch_part.rescale_geometry_to_mass(old_dry);
        asm.parts.push(patch_part);
    } else {
        // Fallback when part cap reached: merge into an existing part with matching redox sign,
        // or return to first part if single-material.
        let slice_chem = slice.matter.chemical_energy_j();
        let target_idx = asm
            .parts
            .iter()
            .position(|p| (p.matter.chemical_energy_j() > 1.0) == (slice_chem > 1.0))
            .unwrap_or(0);
        asm.parts[target_idx].matter.merge_from(&slice.matter);
        asm.parts[target_idx].water_kg += slice.water_kg;
        asm.parts[target_idx].heat_j += slice.heat_j;
        asm.parts[target_idx].sync();
    }
    let before = asm.structural_condition_0_1;
    let gain = (0.20 + 0.45 * (slice_kg / 2.0).min(1.0) as f32).min(1.0 - before);
    asm.structural_condition_0_1 = (before + gain).clamp(0.0, 1.0);
    for j in &mut asm.joints {
        j.tightness_0_1 = (j.tightness_0_1 + gain * 0.5).clamp(0.05, 1.0);
    }
    gain
}

#[cfg(test)]
mod tests {
    use super::*;
    use soc_core::{Inventory, PartId};

    fn make_structure(mat_id: u16) -> AssemblyInstance {
        let s1 = archetype_sample(mat_id, 25.0, 290.0);
        let s2 = archetype_sample(mat_id, 25.0, 290.0);
        let g = PartGeometry::from_box_and_edge(2.2, 0.3, 2.0, 25.0, 1000.0, 1.4);
        let p1 = PhysicalPart::from_matter(PartId(1), s1, 0.0, g.clone());
        let p2 = PhysicalPart::from_matter(PartId(2), s2, 0.0, g);
        let mut asm = AssemblyInstance::single_part(AssemblyId::new(1), WorldPos::new(10.0, 10.0, 0), p1, None, 0);
        asm.parts.push(p2);
        let bind = archetype_sample(mat_id, 0.5, 290.0);
        asm.joints.push(PhysicalJoint::rigid(0, 1, bind, 0.9));
        asm
    }

    #[test]
    fn stone_outlasts_wood_in_hazards_and_physical_repair_conserves_matter_and_energy() {
        let table = MaterialTable::builtin().expect("table");
        // 4 = Granite stone, 21 = Softwood/wood
        let mut stone = make_structure(4);
        let mut wood = make_structure(21);
        for _ in 0..10 {
            step_structural_weathering(&mut stone, 13.0, 0.45, 0.0, 120.0, 0.0, 100.0, 86_400.0);
            step_structural_weathering(&mut wood, 13.0, 0.45, 0.0, 120.0, 0.0, 100.0, 86_400.0);
        }
        assert!(wood.structural_condition_0_1 < 0.75, "wood structure weathers under storm/flood");
        assert!(
            stone.structural_condition_0_1 > wood.structural_condition_0_1,
            "harder stone outlasts wood ({:.3} > {:.3})",
            stone.structural_condition_0_1,
            wood.structural_condition_0_1
        );

        // Conserved physical repair restores wood condition with 0 µg / 0 µJ drift!
        let rep_sample = archetype_sample(21, 5.0, 290.0);
        let mut repair_timber = PhysicalPart::from_matter(
            PartId(99),
            rep_sample,
            0.0,
            PartGeometry::from_box_and_edge(1.5, 0.2, 0.2, 5.0, 800.0, 1.4),
        );
        let mut inv_before = Inventory::new();
        wood.add_to_inventory(&mut inv_before);
        repair_timber.add_to_inventory(&mut inv_before);
        let e_before = wood.total_thermal_energy_j(table)
            + wood.total_chemical_energy_j(table)
            + repair_timber.thermal_energy_j(table)
            + repair_timber.chemical_energy_j(table);

        let before_cond = wood.structural_condition_0_1;
        let gain = repair_assembly_with_part(&mut wood, &mut repair_timber, 0.5, PartId(100));
        assert!(gain > 0.2 && wood.structural_condition_0_1 > before_cond);

        let mut inv_after = Inventory::new();
        wood.add_to_inventory(&mut inv_after);
        repair_timber.add_to_inventory(&mut inv_after);
        let e_after = wood.total_thermal_energy_j(table)
            + wood.total_chemical_energy_j(table)
            + repair_timber.thermal_energy_j(table)
            + repair_timber.chemical_energy_j(table);

        assert!((inv_after.total_kg() - inv_before.total_kg()).abs() < 1e-9, "exact mass conservation on repair");
        assert!((e_after - e_before).abs() < 1e-6, "exact energy conservation on repair");
    }
}
