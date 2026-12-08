//! 24-element conserved matter basis, continuous chemical-bond topology, and smooth
//! physics-derived material properties (Issue #52 Phase 2, US #17).
//!
//! Replaces the legacy 200-row CSV nearest-vector lookup with conserved elemental pools
//! (`H..Inert`), structural bond fractions, enthalpy/phase state, microstructure
//! (`crystallinity`, `work_hardening`, `fatigue`), and semiconductor carrier balance
//! (`dopant_carrier`).

use crate::mix::MaterialProps;
use serde::{Deserialize, Serialize};
use soc_core::{CanonicalHasher, Inventory, NUM_ELEMENTS};

/// The 24 conserved elemental pools in `Society`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum Element {
    H = 0,
    C = 1,
    N = 2,
    O = 3,
    Na = 4,
    Mg = 5,
    Al = 6,
    Si = 7,
    P = 8,
    S = 9,
    Cl = 10,
    K = 11,
    Ca = 12,
    Ti = 13,
    Fe = 14,
    Cu = 15,
    Zn = 16,
    Sn = 17,
    Pb = 18,
    Li = 19,
    Ag = 20,
    Au = 21,
    /// Trace semiconductor dopants (B/As/Ga/In/Ge group).
    Dopant = 22,
    /// Noble gases and chemically inert refractory gangue.
    Inert = 23,
}

impl Element {
    pub const ALL: [Element; NUM_ELEMENTS] = [
        Self::H, Self::C, Self::N, Self::O, Self::Na, Self::Mg, Self::Al, Self::Si,
        Self::P, Self::S, Self::Cl, Self::K, Self::Ca, Self::Ti, Self::Fe, Self::Cu,
        Self::Zn, Self::Sn, Self::Pb, Self::Li, Self::Ag, Self::Au, Self::Dopant, Self::Inert,
    ];

    #[inline(always)]
    pub const fn idx(self) -> usize {
        self as usize
    }

    #[inline(always)]
    pub const fn spec(self) -> &'static ElementSpec {
        &ELEMENT_SPECS[self as usize]
    }
}

/// Physical and thermodynamic constants for one conserved element.
#[derive(Debug, Clone, Copy)]
pub struct ElementSpec {
    /// Observer-only symbol (NEVER exposed to agent minds, `INV-05`).
    pub symbol: &'static str,
    /// Atomic weight (g/mol).
    pub molar_mass_g_mol: f64,
    /// Pure condensed-phase density (g/cm^3).
    pub density_g_cm3: f32,
    /// Standard electrode reduction potential E° vs SHE (V).
    pub std_potential_v: f32,
    /// Pure melting point (K).
    pub melt_k: f32,
    /// Pure boiling point (K).
    pub boil_k: f32,
    /// Specific heat capacity (J/kg/K).
    pub specific_heat_j_kg_k: f64,
    /// Pure metallic electrical conductivity `log10(S/m)` (or covalent/nonmetal value).
    pub base_log_elec_s_m: f32,
    /// Pure thermal conductivity (W/m/K).
    pub base_thermal_cond_w_mk: f32,
    /// Intrinsic ferromagnetic/paramagnetic index `[0..9]`.
    pub magnetic_index: f32,
    /// Stoichiometric kg of oxygen required to fully oxidize 1 kg of this element.
    pub o_per_kg_oxidized: f64,
    /// Standard oxidation enthalpy (J per kg of free unoxidized element -> reference oxide).
    /// Zero for oxygen, nitrogen, halogens, and inert gases.
    pub ox_enthalpy_j_per_kg: f64,
    /// Ellingham oxide stability rank (higher = binds oxygen first; e.g. Ca/Al/Si > Fe > Cu > C/H).
    pub oxide_affinity_rank: u8,
}

/// Exact stoichiometric mass fractions for pure `H2O` (conserving H & O to 0 µg).
pub const H2O_H_FRAC: f64 = 2.01588 / 18.01528;
pub const H2O_O_FRAC: f64 = 1.0 - H2O_H_FRAC;
pub const O_PER_KG_H: f64 = H2O_O_FRAC / H2O_H_FRAC;

/// Exact stoichiometric mass fractions for `CO2`.
pub const CO2_C_FRAC: f64 = 12.011 / 44.009;
pub const CO2_O_FRAC: f64 = 1.0 - CO2_C_FRAC;
pub const O_PER_KG_C: f64 = CO2_O_FRAC / CO2_C_FRAC;

/// Exact stoichiometric mass fractions for `O2`, `N2`, `C` (soot/charcoal).
pub const FRACS_WATER: [f64; NUM_ELEMENTS] = {
    let mut a = [0.0; NUM_ELEMENTS];
    a[Element::H as usize] = H2O_H_FRAC;
    a[Element::O as usize] = H2O_O_FRAC;
    a
};
pub const FRACS_O2: [f64; NUM_ELEMENTS] = {
    let mut a = [0.0; NUM_ELEMENTS];
    a[Element::O as usize] = 1.0;
    a
};
pub const FRACS_CO2: [f64; NUM_ELEMENTS] = {
    let mut a = [0.0; NUM_ELEMENTS];
    a[Element::C as usize] = CO2_C_FRAC;
    a[Element::O as usize] = CO2_O_FRAC;
    a
};
pub const FRACS_N2: [f64; NUM_ELEMENTS] = {
    let mut a = [0.0; NUM_ELEMENTS];
    a[Element::N as usize] = 1.0;
    a
};
pub const FRACS_CARBON: [f64; NUM_ELEMENTS] = {
    let mut a = [0.0; NUM_ELEMENTS];
    a[Element::C as usize] = 1.0;
    a
};

/// Reference table for all 24 elements.
pub const ELEMENT_SPECS: [ElementSpec; NUM_ELEMENTS] = [
    // 0: H (2H + O -> H2O; exact O_PER_KG_H; ΔH_ox = 120.0 MJ/kg H -> LHV ~120 MJ/kg)
    ElementSpec {
        symbol: "H", molar_mass_g_mol: 1.00794, density_g_cm3: 0.089, std_potential_v: 0.00,
        melt_k: 14.0, boil_k: 20.3, specific_heat_j_kg_k: 14300.0, base_log_elec_s_m: -14.0,
        base_thermal_cond_w_mk: 0.18, magnetic_index: 0.0, o_per_kg_oxidized: O_PER_KG_H,
        ox_enthalpy_j_per_kg: 120.0e6, oxide_affinity_rank: 3,
    },
    // 1: C (C + 2O -> CO2; exact O_PER_KG_C; ΔH_ox = 32.79 MJ/kg C)
    ElementSpec {
        symbol: "C", molar_mass_g_mol: 12.011, density_g_cm3: 2.1, std_potential_v: 0.13,
        melt_k: 3800.0, boil_k: 4300.0, specific_heat_j_kg_k: 710.0, base_log_elec_s_m: 3.5,
        base_thermal_cond_w_mk: 25.0, magnetic_index: 0.0, o_per_kg_oxidized: O_PER_KG_C,
        ox_enthalpy_j_per_kg: 32.79e6, oxide_affinity_rank: 4,
    },
    // 2: N
    ElementSpec {
        symbol: "N", molar_mass_g_mol: 14.007, density_g_cm3: 0.00125, std_potential_v: 0.0,
        melt_k: 63.0, boil_k: 77.4, specific_heat_j_kg_k: 1040.0, base_log_elec_s_m: -15.0,
        base_thermal_cond_w_mk: 0.026, magnetic_index: 0.0, o_per_kg_oxidized: 0.0,
        ox_enthalpy_j_per_kg: 0.0, oxide_affinity_rank: 0,
    },
    // 3: O
    ElementSpec {
        symbol: "O", molar_mass_g_mol: 15.999, density_g_cm3: 0.00143, std_potential_v: 1.23,
        melt_k: 54.4, boil_k: 90.2, specific_heat_j_kg_k: 918.0, base_log_elec_s_m: -15.0,
        base_thermal_cond_w_mk: 0.027, magnetic_index: 0.1, o_per_kg_oxidized: 0.0,
        ox_enthalpy_j_per_kg: 0.0, oxide_affinity_rank: 0,
    },
    // 4: Na
    ElementSpec {
        symbol: "Na", molar_mass_g_mol: 22.990, density_g_cm3: 0.97, std_potential_v: -2.71,
        melt_k: 371.0, boil_k: 1156.0, specific_heat_j_kg_k: 1230.0, base_log_elec_s_m: 7.3,
        base_thermal_cond_w_mk: 142.0, magnetic_index: 0.0, o_per_kg_oxidized: 0.3480,
        ox_enthalpy_j_per_kg: 9.0e6, oxide_affinity_rank: 16,
    },
    // 5: Mg
    ElementSpec {
        symbol: "Mg", molar_mass_g_mol: 24.305, density_g_cm3: 1.74, std_potential_v: -2.37,
        melt_k: 923.0, boil_k: 1363.0, specific_heat_j_kg_k: 1020.0, base_log_elec_s_m: 7.35,
        base_thermal_cond_w_mk: 156.0, magnetic_index: 0.0, o_per_kg_oxidized: 0.6583,
        ox_enthalpy_j_per_kg: 24.7e6, oxide_affinity_rank: 20,
    },
    // 6: Al
    ElementSpec {
        symbol: "Al", molar_mass_g_mol: 26.982, density_g_cm3: 2.70, std_potential_v: -1.66,
        melt_k: 933.5, boil_k: 2792.0, specific_heat_j_kg_k: 897.0, base_log_elec_s_m: 7.58,
        base_thermal_cond_w_mk: 237.0, magnetic_index: 0.0, o_per_kg_oxidized: 0.8894,
        ox_enthalpy_j_per_kg: 31.0e6, oxide_affinity_rank: 19,
    },
    // 7: Si
    ElementSpec {
        symbol: "Si", molar_mass_g_mol: 28.085, density_g_cm3: 2.33, std_potential_v: -0.86,
        melt_k: 1687.0, boil_k: 3538.0, specific_heat_j_kg_k: 710.0, base_log_elec_s_m: -3.2,
        base_thermal_cond_w_mk: 149.0, magnetic_index: 0.0, o_per_kg_oxidized: 1.1393,
        ox_enthalpy_j_per_kg: 32.4e6, oxide_affinity_rank: 15,
    },
    // 8: P
    ElementSpec {
        symbol: "P", molar_mass_g_mol: 30.974, density_g_cm3: 1.82, std_potential_v: -0.50,
        melt_k: 317.0, boil_k: 553.0, specific_heat_j_kg_k: 770.0, base_log_elec_s_m: -9.0,
        base_thermal_cond_w_mk: 0.24, magnetic_index: 0.0, o_per_kg_oxidized: 1.2913,
        ox_enthalpy_j_per_kg: 24.0e6, oxide_affinity_rank: 13,
    },
    // 9: S
    ElementSpec {
        symbol: "S", molar_mass_g_mol: 32.06, density_g_cm3: 2.07, std_potential_v: 0.14,
        melt_k: 388.4, boil_k: 717.8, specific_heat_j_kg_k: 710.0, base_log_elec_s_m: -15.0,
        base_thermal_cond_w_mk: 0.205, magnetic_index: 0.0, o_per_kg_oxidized: 0.9981,
        ox_enthalpy_j_per_kg: 9.26e6, oxide_affinity_rank: 2,
    },
    // 10: Cl
    ElementSpec {
        symbol: "Cl", molar_mass_g_mol: 35.45, density_g_cm3: 0.0032, std_potential_v: 1.36,
        melt_k: 171.6, boil_k: 239.1, specific_heat_j_kg_k: 480.0, base_log_elec_s_m: -14.0,
        base_thermal_cond_w_mk: 0.009, magnetic_index: 0.0, o_per_kg_oxidized: 0.0,
        ox_enthalpy_j_per_kg: 0.0, oxide_affinity_rank: 0,
    },
    // 11: K
    ElementSpec {
        symbol: "K", molar_mass_g_mol: 39.098, density_g_cm3: 0.86, std_potential_v: -2.93,
        melt_k: 336.5, boil_k: 1032.0, specific_heat_j_kg_k: 757.0, base_log_elec_s_m: 7.15,
        base_thermal_cond_w_mk: 102.0, magnetic_index: 0.0, o_per_kg_oxidized: 0.2046,
        ox_enthalpy_j_per_kg: 4.6e6, oxide_affinity_rank: 17,
    },
    // 12: Ca
    ElementSpec {
        symbol: "Ca", molar_mass_g_mol: 40.078, density_g_cm3: 1.55, std_potential_v: -2.87,
        melt_k: 1115.0, boil_k: 1757.0, specific_heat_j_kg_k: 647.0, base_log_elec_s_m: 7.45,
        base_thermal_cond_w_mk: 201.0, magnetic_index: 0.0, o_per_kg_oxidized: 0.3992,
        ox_enthalpy_j_per_kg: 15.8e6, oxide_affinity_rank: 21,
    },
    // 13: Ti
    ElementSpec {
        symbol: "Ti", molar_mass_g_mol: 47.867, density_g_cm3: 4.51, std_potential_v: -1.63,
        melt_k: 1941.0, boil_k: 3560.0, specific_heat_j_kg_k: 523.0, base_log_elec_s_m: 6.38,
        base_thermal_cond_w_mk: 21.9, magnetic_index: 0.2, o_per_kg_oxidized: 0.6685,
        ox_enthalpy_j_per_kg: 19.7e6, oxide_affinity_rank: 18,
    },
    // 14: Fe (2Fe + 3O -> Fe2O3; O/Fe = 0.4297; ΔH_ox = 7.38 MJ/kg Fe)
    ElementSpec {
        symbol: "Fe", molar_mass_g_mol: 55.845, density_g_cm3: 7.87, std_potential_v: -0.44,
        melt_k: 1811.0, boil_k: 3134.0, specific_heat_j_kg_k: 449.0, base_log_elec_s_m: 7.0,
        base_thermal_cond_w_mk: 80.4, magnetic_index: 8.2, o_per_kg_oxidized: 0.42973,
        ox_enthalpy_j_per_kg: 7.38e6, oxide_affinity_rank: 10,
    },
    // 15: Cu (Cu + O -> CuO; O/Cu = 0.2518; ΔH_ox = 2.45 MJ/kg Cu)
    ElementSpec {
        symbol: "Cu", molar_mass_g_mol: 63.546, density_g_cm3: 8.96, std_potential_v: 0.34,
        melt_k: 1357.8, boil_k: 2835.0, specific_heat_j_kg_k: 385.0, base_log_elec_s_m: 7.77,
        base_thermal_cond_w_mk: 401.0, magnetic_index: 0.0, o_per_kg_oxidized: 0.25177,
        ox_enthalpy_j_per_kg: 2.45e6, oxide_affinity_rank: 7,
    },
    // 16: Zn (Zn + O -> ZnO; O/Zn = 0.2447; ΔH_ox = 5.36 MJ/kg Zn)
    ElementSpec {
        symbol: "Zn", molar_mass_g_mol: 65.38, density_g_cm3: 7.14, std_potential_v: -0.76,
        melt_k: 692.7, boil_k: 1180.0, specific_heat_j_kg_k: 388.0, base_log_elec_s_m: 7.22,
        base_thermal_cond_w_mk: 116.0, magnetic_index: 0.0, o_per_kg_oxidized: 0.24471,
        ox_enthalpy_j_per_kg: 5.36e6, oxide_affinity_rank: 11,
    },
    // 17: Sn (Sn + 2O -> SnO2; O/Sn = 0.2695; ΔH_ox = 4.87 MJ/kg Sn)
    ElementSpec {
        symbol: "Sn", molar_mass_g_mol: 118.71, density_g_cm3: 7.31, std_potential_v: -0.14,
        melt_k: 505.1, boil_k: 2875.0, specific_heat_j_kg_k: 228.0, base_log_elec_s_m: 6.94,
        base_thermal_cond_w_mk: 66.8, magnetic_index: 0.0, o_per_kg_oxidized: 0.26955,
        ox_enthalpy_j_per_kg: 4.87e6, oxide_affinity_rank: 9,
    },
    // 18: Pb (Pb + O -> PbO; O/Pb = 0.0772; ΔH_ox = 1.05 MJ/kg Pb)
    ElementSpec {
        symbol: "Pb", molar_mass_g_mol: 207.2, density_g_cm3: 11.34, std_potential_v: -0.13,
        melt_k: 600.6, boil_k: 2022.0, specific_heat_j_kg_k: 129.0, base_log_elec_s_m: 6.68,
        base_thermal_cond_w_mk: 35.3, magnetic_index: 0.0, o_per_kg_oxidized: 0.07722,
        ox_enthalpy_j_per_kg: 1.05e6, oxide_affinity_rank: 8,
    },
    // 19: Li
    ElementSpec {
        symbol: "Li", molar_mass_g_mol: 6.94, density_g_cm3: 0.534, std_potential_v: -3.04,
        melt_k: 453.7, boil_k: 1603.0, specific_heat_j_kg_k: 3582.0, base_log_elec_s_m: 7.03,
        base_thermal_cond_w_mk: 84.8, magnetic_index: 0.0, o_per_kg_oxidized: 1.1527,
        ox_enthalpy_j_per_kg: 43.0e6, oxide_affinity_rank: 22,
    },
    // 20: Ag
    ElementSpec {
        symbol: "Ag", molar_mass_g_mol: 107.87, density_g_cm3: 10.49, std_potential_v: 0.80,
        melt_k: 1234.9, boil_k: 2435.0, specific_heat_j_kg_k: 235.0, base_log_elec_s_m: 7.80,
        base_thermal_cond_w_mk: 429.0, magnetic_index: 0.0, o_per_kg_oxidized: 0.0742,
        ox_enthalpy_j_per_kg: 0.14e6, oxide_affinity_rank: 6,
    },
    // 21: Au
    ElementSpec {
        symbol: "Au", molar_mass_g_mol: 196.97, density_g_cm3: 19.30, std_potential_v: 1.50,
        melt_k: 1337.3, boil_k: 3129.0, specific_heat_j_kg_k: 129.0, base_log_elec_s_m: 7.65,
        base_thermal_cond_w_mk: 318.0, magnetic_index: 0.0, o_per_kg_oxidized: 0.0,
        ox_enthalpy_j_per_kg: 0.0, oxide_affinity_rank: 5,
    },
    // 22: Dopant (B/P/As/Ge trace semiconductor dopants)
    ElementSpec {
        symbol: "Dp", molar_mass_g_mol: 10.81, density_g_cm3: 2.34, std_potential_v: -0.87,
        melt_k: 2349.0, boil_k: 4200.0, specific_heat_j_kg_k: 1026.0, base_log_elec_s_m: -4.0,
        base_thermal_cond_w_mk: 27.4, magnetic_index: 0.0, o_per_kg_oxidized: 1.11,
        ox_enthalpy_j_per_kg: 18.0e6, oxide_affinity_rank: 14,
    },
    // 23: Inert (noble gases / refractory inert gangue)
    ElementSpec {
        symbol: "In", molar_mass_g_mol: 39.95, density_g_cm3: 2.4, std_potential_v: 0.0,
        melt_k: 1800.0, boil_k: 3000.0, specific_heat_j_kg_k: 800.0, base_log_elec_s_m: -14.0,
        base_thermal_cond_w_mk: 1.2, magnetic_index: 0.0, o_per_kg_oxidized: 0.0,
        ox_enthalpy_j_per_kg: 0.0, oxide_affinity_rank: 0,
    },
];

/// Order of elements from highest to lowest oxygen affinity (Ellingham diagram priority).
const OXIDE_AFFINITY_ORDER: [usize; 19] = [
    Element::Li as usize,
    Element::Ca as usize,
    Element::Mg as usize,
    Element::Al as usize,
    Element::Ti as usize,
    Element::K as usize,
    Element::Na as usize,
    Element::Si as usize,
    Element::Dopant as usize,
    Element::P as usize,
    Element::Zn as usize,
    Element::Fe as usize,
    Element::Sn as usize,
    Element::Pb as usize,
    Element::Cu as usize,
    Element::Ag as usize,
    Element::C as usize,
    Element::H as usize,
    Element::S as usize,
];

/// Thermodynamic phase of a `MatterSample`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum PhaseState {
    #[default]
    Solid = 0,
    Liquid = 1,
    Gas = 2,
    Plasma = 3,
}

/// Structural chemical-bond fractions summing to 1.0.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BondTopology {
    pub metallic: f32,
    pub ionic: f32,
    pub covalent_net: f32,
    pub silicate_glass: f32,
    pub hydrocarbon: f32,
    pub carbohydrate: f32,
    pub lipid: f32,
    pub protein: f32,
}

impl Default for BondTopology {
    fn default() -> Self {
        Self {
            metallic: 0.0,
            ionic: 0.0,
            covalent_net: 1.0,
            silicate_glass: 0.0,
            hydrocarbon: 0.0,
            carbohydrate: 0.0,
            lipid: 0.0,
            protein: 0.0,
        }
    }
}

impl BondTopology {
    pub const fn metallic() -> Self {
        Self { metallic: 1.0, ionic: 0.0, covalent_net: 0.0, silicate_glass: 0.0, hydrocarbon: 0.0, carbohydrate: 0.0, lipid: 0.0, protein: 0.0 }
    }
    pub const fn ionic() -> Self {
        Self { metallic: 0.0, ionic: 1.0, covalent_net: 0.0, silicate_glass: 0.0, hydrocarbon: 0.0, carbohydrate: 0.0, lipid: 0.0, protein: 0.0 }
    }
    pub const fn covalent_net() -> Self {
        Self { metallic: 0.0, ionic: 0.0, covalent_net: 1.0, silicate_glass: 0.0, hydrocarbon: 0.0, carbohydrate: 0.0, lipid: 0.0, protein: 0.0 }
    }
    pub const fn silicate_glass() -> Self {
        Self { metallic: 0.0, ionic: 0.0, covalent_net: 0.0, silicate_glass: 1.0, hydrocarbon: 0.0, carbohydrate: 0.0, lipid: 0.0, protein: 0.0 }
    }
    pub const fn hydrocarbon() -> Self {
        Self { metallic: 0.0, ionic: 0.0, covalent_net: 0.0, silicate_glass: 0.0, hydrocarbon: 1.0, carbohydrate: 0.0, lipid: 0.0, protein: 0.0 }
    }
    pub const fn carbohydrate() -> Self {
        Self { metallic: 0.0, ionic: 0.0, covalent_net: 0.0, silicate_glass: 0.0, hydrocarbon: 0.0, carbohydrate: 1.0, lipid: 0.0, protein: 0.0 }
    }
    pub const fn lipid() -> Self {
        Self { metallic: 0.0, ionic: 0.0, covalent_net: 0.0, silicate_glass: 0.0, hydrocarbon: 0.0, carbohydrate: 0.0, lipid: 1.0, protein: 0.0 }
    }
    pub const fn protein() -> Self {
        Self { metallic: 0.0, ionic: 0.0, covalent_net: 0.0, silicate_glass: 0.0, hydrocarbon: 0.0, carbohydrate: 0.0, lipid: 0.0, protein: 1.0 }
    }

    pub fn normalize(&mut self) {
        let sum = self.metallic.max(0.0)
            + self.ionic.max(0.0)
            + self.covalent_net.max(0.0)
            + self.silicate_glass.max(0.0)
            + self.hydrocarbon.max(0.0)
            + self.carbohydrate.max(0.0)
            + self.lipid.max(0.0)
            + self.protein.max(0.0);
        if sum > 1e-9 {
            let inv = 1.0 / sum;
            self.metallic = self.metallic.max(0.0) * inv;
            self.ionic = self.ionic.max(0.0) * inv;
            self.covalent_net = self.covalent_net.max(0.0) * inv;
            self.silicate_glass = self.silicate_glass.max(0.0) * inv;
            self.hydrocarbon = self.hydrocarbon.max(0.0) * inv;
            self.carbohydrate = self.carbohydrate.max(0.0) * inv;
            self.lipid = self.lipid.max(0.0) * inv;
            self.protein = self.protein.max(0.0) * inv;
        } else {
            *self = Self::default();
        }
    }

    pub fn blend(&self, w_self: f32, other: &Self, w_other: f32) -> Self {
        let mut out = Self {
            metallic: self.metallic * w_self + other.metallic * w_other,
            ionic: self.ionic * w_self + other.ionic * w_other,
            covalent_net: self.covalent_net * w_self + other.covalent_net * w_other,
            silicate_glass: self.silicate_glass * w_self + other.silicate_glass * w_other,
            hydrocarbon: self.hydrocarbon * w_self + other.hydrocarbon * w_other,
            carbohydrate: self.carbohydrate * w_self + other.carbohydrate * w_other,
            lipid: self.lipid * w_self + other.lipid * w_other,
            protein: self.protein * w_self + other.protein * w_other,
        };
        out.normalize();
        out
    }

    pub fn organic_frac(&self) -> f32 {
        (self.hydrocarbon + self.carbohydrate + self.lipid + self.protein).clamp(0.0, 1.0)
    }

    pub fn edible_frac(&self) -> f32 {
        (self.carbohydrate + self.lipid + self.protein).clamp(0.0, 1.0)
    }

    pub fn is_valid(&self) -> bool {
        let vals = [
            self.metallic, self.ionic, self.covalent_net, self.silicate_glass,
            self.hydrocarbon, self.carbohydrate, self.lipid, self.protein,
        ];
        vals.iter().all(|v| v.is_finite() && *v >= 0.0 && *v <= 1.001)
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_f32(self.metallic);
        h.write_f32(self.ionic);
        h.write_f32(self.covalent_net);
        h.write_f32(self.silicate_glass);
        h.write_f32(self.hydrocarbon);
        h.write_f32(self.carbohydrate);
        h.write_f32(self.lipid);
        h.write_f32(self.protein);
    }
}

/// Authoritative continuous elemental & thermodynamic state of a physical parcel of matter.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MatterSample {
    /// Authoritative conserved mass of each of the 24 elements (kg).
    pub elem_kg: [f64; NUM_ELEMENTS],
    /// Structural bond topology fractions.
    pub bonds: BondTopology,
    /// Current thermodynamic phase.
    pub phase: PhaseState,
    /// Sensible enthalpy (J).
    pub enthalpy_j: f64,
    /// Crystal order / quench martensite `[0..1]`.
    pub crystallinity: f32,
    /// Dislocation work hardening `[0..1]`.
    pub work_hardening: f32,
    /// Micro-crack fatigue `[0..1]`.
    pub fatigue: f32,
    /// Semiconductor carrier balance `[-1..+1]` (negative = n-type electron excess, positive = p-type hole excess).
    pub dopant_carrier: f32,
    /// Secondary biochemical toxicity `[0..1]` (alkaloids/venoms; zero for minerals/metals/clean food).
    #[serde(default)]
    pub bio_toxin_0_1: f32,
}

impl Default for MatterSample {
    fn default() -> Self {
        Self {
            elem_kg: [0.0; NUM_ELEMENTS],
            bonds: BondTopology::default(),
            phase: PhaseState::Solid,
            enthalpy_j: 0.0,
            crystallinity: 0.2,
            work_hardening: 0.0,
            fatigue: 0.0,
            dopant_carrier: 0.0,
            bio_toxin_0_1: 0.0,
        }
    }
}

impl MatterSample {
    /// Create a sample from normalized elemental mass fractions, total mass (kg), bond topology,
    /// phase, and temperature (K).
    pub fn from_fracs(
        fracs: [f64; NUM_ELEMENTS],
        mass_kg: f64,
        mut bonds: BondTopology,
        phase: PhaseState,
        temp_k: f64,
    ) -> Self {
        let m = mass_kg.max(0.0);
        let mut elem_kg = [0.0; NUM_ELEMENTS];
        let sum: f64 = fracs.iter().map(|&f| f.max(0.0)).sum();
        if sum > 0.0 {
            let scale = m / sum;
            for i in 0..NUM_ELEMENTS {
                elem_kg[i] = fracs[i].max(0.0) * scale;
            }
        }
        bonds.normalize();
        let mut s = Self {
            elem_kg,
            bonds,
            phase,
            enthalpy_j: 0.0,
            crystallinity: 0.25,
            work_hardening: 0.0,
            fatigue: 0.0,
            dopant_carrier: 0.0,
            bio_toxin_0_1: 0.0,
        };
        s.enthalpy_j = s.heat_capacity_j_k() * temp_k.max(2.7);
        s
    }

    /// Construct a pure single-element sample (e.g. pure Cu, Zn, Fe, Sn, C, Si).
    pub fn pure_element(elem: Element, mass_kg: f64, temp_k: f64) -> Self {
        let mut fracs = [0.0; NUM_ELEMENTS];
        fracs[elem.idx()] = 1.0;
        let bonds = match elem {
            Element::Na | Element::Mg | Element::Al | Element::K | Element::Ca | Element::Ti
            | Element::Fe | Element::Cu | Element::Zn | Element::Sn | Element::Pb
            | Element::Li | Element::Ag | Element::Au => BondTopology::metallic(),
            Element::C => BondTopology::hydrocarbon(),
            Element::Si | Element::Dopant | Element::P | Element::S => BondTopology::covalent_net(),
            _ => BondTopology::ionic(),
        };
        let phase = if temp_k >= f64::from(elem.spec().boil_k) {
            PhaseState::Gas
        } else if temp_k >= f64::from(elem.spec().melt_k) {
            PhaseState::Liquid
        } else {
            PhaseState::Solid
        };
        Self::from_fracs(fracs, mass_kg, bonds, phase, temp_k)
    }

    #[inline]
    pub fn total_kg(&self) -> f64 {
        self.elem_kg.iter().sum()
    }

    #[inline]
    pub fn elem_frac(&self, e: Element) -> f64 {
        let tot = self.total_kg();
        if tot > 1e-18 {
            self.elem_kg[e.idx()] / tot
        } else {
            0.0
        }
    }

    /// Mass-weighted elemental heat capacity (J/K) — a pure state function of `elem_kg` and `bonds`,
    /// never of temperature, guaranteeing exact energy conservation on thermal transfers.
    pub fn heat_capacity_j_k(&self) -> f64 {
        let tot = self.total_kg();
        if tot <= 1e-18 {
            return 1e-9;
        }
        // Water-rich liquid/fluid gets exact 4184 J/kg/K for smooth coupling with patch water.
        let h_f = self.elem_kg[Element::H as usize] / tot;
        let o_f = self.elem_kg[Element::O as usize] / tot;
        if self.phase == PhaseState::Liquid && h_f > 0.08 && o_f > 0.70 {
            return tot * 4184.0;
        }
        if self.phase == PhaseState::Gas {
            return tot * 1000.0;
        }
        let mut c = 0.0;
        for (i, &m) in self.elem_kg.iter().enumerate() {
            if m > 0.0 {
                // Organic C-H-O polymers have bounded vibrational Cp ~1600-1900 J/kg/K rather than free H2 gas Cp.
                let cp = if i == Element::H as usize {
                    2600.0
                } else {
                    ELEMENT_SPECS[i].specific_heat_j_kg_k
                };
                c += m * cp;
            }
        }
        c.max(tot * 120.0).max(1e-9)
    }

    #[inline]
    pub fn temp_k(&self) -> f64 {
        (self.enthalpy_j / self.heat_capacity_j_k()).max(2.7)
    }

    /// Exact Hess's-law chemical energy relative to fully oxidized reference oxides (J).
    /// Depends purely on `elem_kg` so every mass-conserving reaction satisfies
    /// `Q_released = E_chem(inputs) - E_chem(outputs)` with `0 µJ` drift!
    pub fn chemical_energy_j(&self) -> f64 {
        chemical_energy_from_elements(&self.elem_kg)
    }

    /// Standard electrode reduction potential `E°` (V) for metallic/conductive surfaces.
    pub fn std_potential_v(&self) -> f32 {
        let tot = self.total_kg();
        if tot <= 1e-18 {
            return 0.0;
        }
        let mut w_sum = 0.0f64;
        let mut e_sum = 0.0f64;
        for &el in &[
            Element::Li, Element::K, Element::Ca, Element::Na, Element::Mg, Element::Al,
            Element::Ti, Element::Zn, Element::Fe, Element::Sn, Element::Pb, Element::Cu,
            Element::Ag, Element::Au, Element::C,
        ] {
            let m = self.elem_kg[el.idx()];
            if m > 0.0 {
                w_sum += m;
                e_sum += m * f64::from(el.spec().std_potential_v);
            }
        }
        if w_sum > 1e-15 {
            (e_sum / w_sum) as f32
        } else {
            0.0
        }
    }

    /// Smoothly derive all 13 continuous bulk physical properties strictly from elemental
    /// composition, bond topology, phase, and microstructure (zero CSV table lookup!).
    pub fn derive_props(&self) -> MaterialProps {
        let tot = self.total_kg();
        if tot <= 1e-18 {
            return MaterialProps {
                density_g_cm3: 1.0,
                hardness_mohs: 0.0,
                brittleness_0_1: 0.0,
                tensile_mpa: 0.0,
                thermal_ceiling_k: 300.0,
                combustion_mj_kg: 0.0,
                thermal_cond_w_mk: 0.5,
                log10_elec_cond_s_m: -12.0,
                bandgap_ev: 6.0,
                optical_clarity_0_1: 0.0,
                magnetic_index_0_9: 0.0,
                rx_polarity: 0.0,
                bio_utility: 0.0,
            };
        }

        let inv_tot = 1.0 / tot;
        let f = |e: Element| (self.elem_kg[e.idx()] * inv_tot) as f32;
        let (f_h, f_c, _f_n, f_o) = (f(Element::H), f(Element::C), f(Element::N), f(Element::O));
        let (f_na, f_mg, f_al, f_si) = (f(Element::Na), f(Element::Mg), f(Element::Al), f(Element::Si));
        let (f_s, f_cl, f_k, f_ca) = (f(Element::S), f(Element::Cl), f(Element::K), f(Element::Ca));
        let (f_ti, f_fe, f_cu, f_zn) = (f(Element::Ti), f(Element::Fe), f(Element::Cu), f(Element::Zn));
        let (f_sn, f_pb, f_li, f_ag, f_au) = (f(Element::Sn), f(Element::Pb), f(Element::Li), f(Element::Ag), f(Element::Au));
        let f_dp = f(Element::Dopant);

        let b = &self.bonds;
        let heavy_metal = f_fe + f_cu + f_zn + f_sn + f_pb + f_ag + f_au + f_ti;
        let light_metal = f_al + f_mg + f_na + f_k + f_ca + f_li;
        let all_metal = heavy_metal + light_metal;
        let organic = b.organic_frac();
        let is_water_like = self.phase == PhaseState::Liquid && f_h > 0.07 && f_o > 0.65 && all_metal < 0.15;
        let is_gas = self.phase == PhaseState::Gas;
        let is_liquid = self.phase == PhaseState::Liquid;

        // 1. Density (g/cm^3): phase + harmonic elemental blend + structural packing.
        let density_g_cm3 = if is_gas {
            (0.00125 * (1.0 + 0.5 * f_o + 0.6 * f_c)).clamp(0.0001, 0.009)
        } else if is_water_like {
            (1.0 + 0.8 * (f_na + f_cl + f_s + f_ca + f_k)).clamp(0.8, 2.2)
        } else {
            let mut rho_sum = 0.0f32;
            for (i, spec) in ELEMENT_SPECS.iter().enumerate() {
                let frac = (self.elem_kg[i] * inv_tot) as f32;
                if frac > 0.0 {
                    // Bound O/H/N/Cl in condensed minerals/organics pack at ~1.6-2.5 g/cm^3, not gas density.
                    let elem_rho = match i {
                        0 => 0.45, // H in solid/liquid
                        2 => 1.15, // N in protein/salt
                        3 => 2.55, // O in oxides/silicates
                        10 => 2.15, // Cl in ionic salts
                        _ => spec.density_g_cm3,
                    };
                    rho_sum += frac * elem_rho;
                }
            }
            // Porous biomass & charcoal are lower density than pure graphite/quartz.
            let porosity_scale = 1.0 - 0.58 * b.carbohydrate - 0.52 * b.lipid - 0.42 * b.protein
                - 0.65 * (b.hydrocarbon * (1.0 - f_si - all_metal).max(0.0));
            (rho_sum * porosity_scale.clamp(0.28, 1.05)).clamp(0.15, 22.0)
        };

        // 2. Thermal ceiling / melting point (K).
        let melt_metal = if all_metal > 0.01 {
            let mut m_num = 0.0f32;
            for &el in &[
                Element::Fe, Element::Cu, Element::Zn, Element::Sn, Element::Pb,
                Element::Ti, Element::Al, Element::Mg, Element::Ag, Element::Au, Element::Li,
            ] {
                m_num += f(el) * el.spec().melt_k;
            }
            (m_num / all_metal.max(0.01)).clamp(450.0, 2200.0)
        } else {
            1200.0
        };
        let thermal_ceiling_k = if is_gas {
            300.0
        } else if is_water_like {
            373.15
        } else {
            let t_base = b.metallic * melt_metal
                + b.covalent_net * (1750.0 + 1400.0 * f_c + 230.0 * f_si)
                + b.silicate_glass * (1550.0 - 300.0 * (f_na + f_k + f_ca))
                + b.ionic * (1250.0 + 400.0 * f_al + 350.0 * f_fe - 250.0 * (f_na + f_cl))
                + b.hydrocarbon * (560.0 + 2800.0 * (f_c - 2.0 * f_h).clamp(0.0, 1.0))
                + b.carbohydrate * 530.0
                + b.lipid * 480.0
                + b.protein * 460.0;
            t_base.clamp(250.0, 4000.0)
        };

        // 3. Alloy solid-solution & interstitial hardening (pure physics — emerges from composition!).
        // Bronze: Cu + Sn (8-16% Sn) or Brass: Cu + Zn
        let bronze_boost = if b.metallic > 0.5 && f_cu > 0.5 && (f_sn > 0.03 || f_zn > 0.08) {
            let solute = (f_sn * 8.0 + f_zn * 2.5).min(1.0);
            1.0 + 0.65 * solute
        } else {
            1.0
        };
        // Steel: Fe + C (0.15%-2.2% C) with quench crystallinity martensite boost!
        let steel_boost = if b.metallic > 0.5 && f_fe > 0.7 && f_c > 0.001 && f_c < 0.05 {
            let c_opt = (f_c / 0.008).min(1.4);
            1.0 + 0.55 * c_opt + 0.45 * c_opt * self.crystallinity
        } else {
            1.0
        };
        let alloy_boost = bronze_boost.max(steel_boost);

        // 4. Hardness (Mohs 0..10), Brittleness (0..1), Tensile Strength (MPa).
        let (hardness_mohs, brittleness_0_1, tensile_mpa) = if is_gas || is_liquid {
            (0.0, 0.0, 0.0)
        } else {
            // Base metallic hardness from element mix (Fe~4.0, Ti~6.0, Cu~3.0, Zn~2.5, Sn~1.6, Pb~1.5)
            let metal_h = if all_metal > 0.01 {
                (f_fe * 4.0 + f_ti * 6.0 + f_cu * 3.0 + f_zn * 2.5 + f_sn * 1.6 + f_pb * 1.5
                    + f_al * 2.7 + f_ag * 2.5 + f_au * 2.5 + f_mg * 2.5)
                    / all_metal.max(0.01)
            } else {
                3.0
            };
            let work_boost = 1.0 + 0.25 * self.work_hardening + 0.20 * self.crystallinity * b.metallic;
            // Hydrated clay (Al+Si+O+H phyllosilicate with low crystallinity) is soft (~1.2); dry sintered silicate is hard (~6.0)!
            let clay_softness = (f_h * 55.0).clamp(0.0, 0.95) * (1.0 - self.crystallinity).clamp(0.0, 1.0) * (b.ionic + 0.4 * b.covalent_net);
            let h_covalent = if f_si > 0.85 && f_o < 0.08 {
                6.5 // crystalline Si
            } else if f_c > 0.85 && self.crystallinity > 0.8 {
                9.5 // diamond-like
            } else {
                7.0 - 2.0 * clay_softness // quartz / flint / obsidian
            };
            let h_ionic = (3.5 + 1.5 * f_al + 1.0 * f_fe - 3.4 * clay_softness).clamp(0.8, 7.0);
            let h_glass = (5.8 + 0.8 * f_al - 0.8 * (f_na + f_k)).clamp(4.5, 7.2);
            let h_carb = 0.5 + 2.4 * self.crystallinity;
            let h_prot = 0.4 + 1.8 * self.crystallinity;
            let h_raw = b.metallic * metal_h * alloy_boost * work_boost
                + b.covalent_net * h_covalent
                + b.silicate_glass * h_glass
                + b.ionic * h_ionic
                + b.hydrocarbon * (1.2 + 1.0 * f_c)
                + b.carbohydrate * h_carb
                + b.lipid * (0.3 + 0.8 * self.crystallinity)
                + b.protein * h_prot;

            let brit = b.metallic * (0.08 + 0.12 * self.work_hardening + if f_c > 0.025 && f_fe > 0.7 { 0.45 } else { 0.0 })
                + b.covalent_net * (0.88 - 0.35 * clay_softness)
                + b.silicate_glass * 0.90
                + b.ionic * (0.72 - 0.55 * clay_softness)
                + b.hydrocarbon * (0.55 * f_c)
                + b.carbohydrate * (0.12 + 0.18 * self.crystallinity)
                + b.lipid * 0.05
                + b.protein * 0.08;

            let metal_tensile = (f_fe * 320.0 + f_ti * 430.0 + f_cu * 220.0 + f_zn * 120.0
                + f_sn * 40.0 + f_pb * 18.0 + f_al * 110.0 + f_ag * 140.0 + f_au * 120.0)
                / all_metal.max(0.01);
            let t_carb = 3.0 + 70.0 * self.crystallinity;
            let t_prot = 4.0 + 60.0 * self.crystallinity;
            let t_raw = (b.metallic * metal_tensile * alloy_boost * (1.0 + 0.5 * self.work_hardening + 0.4 * self.crystallinity)
                + b.covalent_net * 45.0
                + b.silicate_glass * 35.0
                + b.ionic * 18.0
                + b.hydrocarbon * 10.0
                + b.carbohydrate * t_carb
                + b.lipid * (1.5 + 15.0 * self.crystallinity)
                + b.protein * t_prot)
                * (1.0 - 0.8 * self.fatigue).max(0.05);

            (h_raw.clamp(0.05, 10.0), brit.clamp(0.0, 1.0), t_raw.max(0.0))
        };

        // 5. Combustion energy (MJ/kg) derived from exact Hess's-law chemical energy.
        let chem_mj_kg = (self.chemical_energy_j() * inv_tot * 1e-6) as f32;
        let combustion_mj_kg = if organic > 0.25 || (f_c > 0.25 && b.metallic < 0.3) || (f_s > 0.5 && f_o < 0.2) {
            chem_mj_kg.clamp(0.0, 50.0)
        } else {
            0.0
        };

        // 6. Thermal conductivity (W/m/K).
        let metal_k = if all_metal > 0.01 {
            (f_cu * 401.0 + f_ag * 429.0 + f_au * 318.0 + f_al * 237.0 + f_zn * 116.0
                + f_fe * 80.4 + f_sn * 66.8 + f_pb * 35.3 + f_ti * 21.9 + f_mg * 156.0)
                / all_metal.max(0.01)
                / alloy_boost.powf(0.8)
        } else {
            50.0
        };
        let thermal_cond_w_mk = if is_gas {
            0.026
        } else if is_water_like {
            0.60
        } else {
            (b.metallic * metal_k
                + b.covalent_net * (2.5 + 140.0 * (f_si - f_o).max(0.0))
                + b.silicate_glass * 1.1
                + b.ionic * 1.8
                + b.hydrocarbon * 0.22
                + b.carbohydrate * 0.14
                + b.lipid * 0.17
                + b.protein * 0.20)
                .clamp(0.02, 430.0)
        };

        // 7. Semiconductor bandgap (eV) & electrical conductivity `log10(S/m)`.
        let is_silicon_semi = b.covalent_net > 0.5 && f_si > 0.70 && f_o < 0.15;
        let is_oxide_semi = b.ionic > 0.5 && (f_cu > 0.4 || f_zn > 0.4 || f_fe > 0.4) && f_o > 0.10;
        let bandgap_ev = if b.metallic > 0.5 && !is_gas {
            0.0
        } else if is_silicon_semi {
            1.12
        } else if is_oxide_semi {
            2.1
        } else if is_water_like {
            6.5
        } else if is_gas {
            10.0
        } else {
            (b.covalent_net * 8.5 + b.silicate_glass * 8.0 + b.ionic * 6.5
                + b.hydrocarbon * (3.5 * (1.0 - f_c).max(0.0))
                + b.carbohydrate * 5.0 + b.lipid * 6.0 + b.protein * 4.5)
                .clamp(0.0, 12.0)
        };

        let log10_elec_cond_s_m = if is_gas {
            -15.0
        } else if is_water_like {
            // Pure water is ~ -5.3; dissolved ions (Na, Cl, K, S, Ca, H-excess) raise conductivity up to +2.0!
            let ionic_solute = (f_na + f_cl + f_k + f_s + f_ca + f_mg).clamp(0.0, 0.5);
            if ionic_solute > 0.002 {
                (-0.5 + (ionic_solute * 100.0).log10() * 1.3).clamp(-0.5, 2.1)
            } else {
                -5.3
            }
        } else if b.metallic > 0.5 {
            let base = (f_cu * 7.77 + f_ag * 7.80 + f_au * 7.65 + f_al * 7.58 + f_zn * 7.22
                + f_fe * 7.0 + f_sn * 6.94 + f_pb * 6.68 + f_ti * 6.38)
                / all_metal.max(0.01);
            (base - 0.35 * (alloy_boost - 1.0)).clamp(4.0, 8.0)
        } else if is_silicon_semi {
            // Intrinsic Si ~ -3.2; doped Si rises sharply to +2.5..+4.0!
            let dopant_mag = (self.dopant_carrier.abs() + f_dp * 50.0).clamp(0.0, 1.0);
            -3.2 + 6.2 * dopant_mag.powf(0.4)
        } else if b.hydrocarbon > 0.5 && f_c > 0.70 {
            // Charcoal / graphite conducts modestly (~ +2.0..+3.5).
            2.2 + 1.2 * self.crystallinity
        } else {
            (-12.0 * (b.covalent_net + b.silicate_glass)
                - 9.0 * b.ionic
                - 11.0 * (b.carbohydrate + b.lipid + b.protein)
                - 6.0 * b.hydrocarbon)
                .clamp(-16.0, 8.0)
        };

        // 8. Optical clarity [0..1]: clear water, gas, or melted silicate glass without opaque metals/C.
        let optical_clarity_0_1 = if is_gas {
            (1.0 - f_c * 8.0).clamp(0.0, 1.0)
        } else if is_water_like {
            (0.92 - f_c * 4.0).clamp(0.0, 0.98)
        } else if b.silicate_glass > 0.6 && heavy_metal < 0.05 && f_c < 0.02 {
            (0.88 * b.silicate_glass * (1.0 - f_al * 1.8).clamp(0.1, 1.0)).clamp(0.0, 0.96)
        } else {
            0.0
        };

        // 9. Magnetic index [0..9]: ferromagnetic metallic Fe, ferrimagnetic Fe-O magnetite.
        let magnetic_index_0_9 = if f_fe > 0.1 {
            if b.metallic > 0.5 {
                (f_fe * 8.4).clamp(0.0, 9.0)
            } else {
                // Magnetite / iron oxides retain ferrimagnetic moment (~3-5.5).
                (f_fe * 6.0 * self.crystallinity.max(0.45)).clamp(0.0, 6.0)
            }
        } else {
            0.0
        };

        // 10. Redox polarity [-1..+1]: derived continuously from electrode potential, oxidation state, and carrier doping.
        let rx_polarity = if is_silicon_semi {
            self.dopant_carrier.clamp(-1.0, 1.0)
        } else if b.metallic > 0.5 {
            // Map E°: Zn(-0.76 V) -> -0.346, Cu(+0.34 V) -> +0.155 => |ΔRx| * 2.2 = 1.10 V!
            (self.std_potential_v() * 0.455).clamp(-1.0, 1.0)
        } else if b.hydrocarbon > 0.5 && f_c > 0.6 {
            -0.65 // charcoal / coke reducer
        } else if is_water_like && (f_s > 0.05 || f_cl > 0.05) {
            0.55 // acid / ionic oxidizer
        } else if b.ionic > 0.4 && f_o > 0.12 && heavy_metal > 0.3 {
            // Metal oxides (hematite, malachite, cassiterite) are oxidizing minerals.
            (0.25 + 0.5 * f_o).clamp(0.15, 0.75)
        } else {
            (self.dopant_carrier * 0.5).clamp(-1.0, 1.0)
        };

        // 11. Bio-utility [-1..+1]: soft edible biomolecules (low-lignin carb/lipid/protein without toxins).
        let bio_utility = if is_water_like && f_pb < 0.001 && f_cu < 0.01 && f_s < 0.05 && f_na < 0.02 {
            0.85
        } else if self.bio_toxin_0_1 > 0.05 || f_pb > 0.05 {
            (-0.85 * self.bio_toxin_0_1.max(if f_pb > 0.05 { 0.8 } else { 0.0 })).clamp(-1.0, 0.0)
        } else if b.edible_frac() > 0.3 && heavy_metal < 0.02 && f_si < 0.1 {
            // Amorphous parenchyma, starch, flesh, and lipid (`crystallinity < 0.45`) are digestible;
            // lignified wood, bast fiber, hide, and sinew (`crystallinity >= 0.50`) resist mammalian enzymes.
            let soft_edible = ((0.5 - self.crystallinity) / 0.5).clamp(0.0, 1.0);
            let nutrient = (b.protein * 0.92 + b.lipid * 0.88 + b.carbohydrate * 0.82) * soft_edible;
            nutrient.clamp(-1.0, 0.95)
        } else {
            0.0
        };

        MaterialProps {
            density_g_cm3,
            hardness_mohs,
            brittleness_0_1,
            tensile_mpa,
            thermal_ceiling_k,
            combustion_mj_kg,
            thermal_cond_w_mk,
            log10_elec_cond_s_m,
            bandgap_ev,
            optical_clarity_0_1,
            magnetic_index_0_9,
            rx_polarity,
            bio_utility,
        }
    }

    /// Merge another sample into `self`, conserving every element and enthalpy identically.
    pub fn merge_from(&mut self, other: &Self) {
        let m_self = self.total_kg();
        let m_other = other.total_kg();
        if m_other <= 0.0 {
            return;
        }
        for i in 0..NUM_ELEMENTS {
            self.elem_kg[i] += other.elem_kg[i];
        }
        let tot = (m_self + m_other).max(1e-18);
        let ws = (m_self / tot) as f32;
        let wo = (m_other / tot) as f32;
        self.bonds = self.bonds.blend(ws, &other.bonds, wo);
        self.enthalpy_j += other.enthalpy_j;
        self.crystallinity = (self.crystallinity * ws + other.crystallinity * wo).clamp(0.0, 1.0);
        self.work_hardening = (self.work_hardening * ws + other.work_hardening * wo).clamp(0.0, 1.0);
        self.fatigue = (self.fatigue * ws + other.fatigue * wo).clamp(0.0, 1.0);
        self.dopant_carrier = (self.dopant_carrier * ws + other.dopant_carrier * wo).clamp(-1.0, 1.0);
        self.bio_toxin_0_1 = (self.bio_toxin_0_1 * ws + other.bio_toxin_0_1 * wo).clamp(0.0, 1.0);
        if m_other > m_self {
            self.phase = other.phase;
        }
    }

    /// Split off a fraction `frac` in `[0, 1]`, conserving every element and enthalpy identically.
    pub fn split_fraction(&mut self, frac: f64) -> Self {
        let f = frac.clamp(0.0, 1.0);
        let mut out = *self;
        for i in 0..NUM_ELEMENTS {
            let take = if f >= 1.0 { self.elem_kg[i] } else { self.elem_kg[i] * f };
            self.elem_kg[i] -= take;
            out.elem_kg[i] = take;
        }
        let dh = if f >= 1.0 { self.enthalpy_j } else { self.enthalpy_j * f };
        self.enthalpy_j -= dh;
        out.enthalpy_j = dh;
        out
    }

    pub fn add_to_inventory(&self, inv: &mut Inventory) {
        inv.add_elements(&self.elem_kg);
    }

    pub fn is_valid(&self) -> bool {
        self.elem_kg.iter().all(|v| v.is_finite() && *v >= 0.0)
            && self.bonds.is_valid()
            && self.enthalpy_j.is_finite()
            && self.enthalpy_j >= 0.0
            && (0.0..=1.0).contains(&self.crystallinity)
            && (0.0..=1.0).contains(&self.work_hardening)
            && (0.0..=1.0).contains(&self.fatigue)
            && (-1.0..=1.0).contains(&self.dopant_carrier)
            && (0.0..=1.0).contains(&self.bio_toxin_0_1)
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        for &m in &self.elem_kg {
            h.write_f64(m);
        }
        self.bonds.hash_into(h);
        h.write_u8(self.phase as u8);
        h.write_f64(self.enthalpy_j);
        h.write_f32(self.crystallinity);
        h.write_f32(self.work_hardening);
        h.write_f32(self.fatigue);
        h.write_f32(self.dopant_carrier);
        h.write_f32(self.bio_toxin_0_1);
    }
}

/// Pure elemental Hess's-law chemical energy relative to fully oxidized reference oxides (J).
///
/// Oxygen (and chlorine anions) bind elements in Ellingham stability priority (`Ca/Mg/Al/Si`
/// down through `Fe/Cu` to `C/H/S`). Only the remaining unoxidized reducing mass carries
/// chemical energy `m_free * ox_enthalpy_j_per_kg`. Because this depends strictly on `elem_kg`,
/// ANY mass-conserving reaction satisfies `Q_rxn = E_chem(in) - E_chem(out)` with zero drift.
pub fn chemical_energy_from_elements(elem_kg: &[f64; NUM_ELEMENTS]) -> f64 {
    // Available oxidizing equivalents expressed in kg-O (Cl acts as half-oxygen equivalent by valence: O=16/2=8, Cl=35.45/1 -> 8/35.45).
    let mut o_avail = elem_kg[Element::O as usize].max(0.0)
        + elem_kg[Element::Cl as usize].max(0.0) * (7.9995 / 35.45);
    let mut energy_j = 0.0;
    for &idx in &OXIDE_AFFINITY_ORDER {
        let m = elem_kg[idx].max(0.0);
        if m <= 0.0 {
            continue;
        }
        let spec = &ELEMENT_SPECS[idx];
        let o_need = m * spec.o_per_kg_oxidized;
        if o_need <= 0.0 {
            continue;
        }
        let o_used = o_avail.min(o_need);
        o_avail -= o_used;
        let unoxidized_frac = ((o_need - o_used) / o_need).clamp(0.0, 1.0);
        energy_j += m * unoxidized_frac * spec.ox_enthalpy_j_per_kg;
    }
    energy_j
}

/// Natural geological / biological raw archetype -> exact normalized 24-element fractions.
/// Precomputed once in a static table (`O(1)` lookup on every conservation & biology pass).
#[inline]
pub fn archetype_elem_fracs(id: u16) -> [f64; NUM_ELEMENTS] {
    static TABLE: std::sync::OnceLock<[[f64; NUM_ELEMENTS]; 201]> = std::sync::OnceLock::new();
    let tbl = TABLE.get_or_init(|| {
        let mut out = [[0.0f64; NUM_ELEMENTS]; 201];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = compute_archetype_elem_fracs(i as u16);
        }
        out
    });
    if usize::from(id) < tbl.len() {
        tbl[usize::from(id)]
    } else {
        compute_archetype_elem_fracs(id)
    }
}

/// Sparse non-zero `(element_index, mass_fraction)` slice for natural archetype `id` (`1..=6` entries vs 24).
#[inline]
pub fn archetype_elem_sparse(id: u16) -> &'static [(usize, f64)] {
    static SPARSE: std::sync::OnceLock<Vec<Vec<(usize, f64)>>> = std::sync::OnceLock::new();
    let tbl = SPARSE.get_or_init(|| {
        (0..201u16)
            .map(|k| {
                let fracs = archetype_elem_fracs(k);
                fracs
                    .iter()
                    .enumerate()
                    .filter_map(|(ei, &f)| (f > 0.0).then_some((ei, f)))
                    .collect()
            })
            .collect()
    });
    if usize::from(id) < tbl.len() {
        &tbl[usize::from(id)]
    } else {
        &tbl[1]
    }
}

fn compute_archetype_elem_fracs(id: u16) -> [f64; NUM_ELEMENTS] {
    let mut f = [0.0f64; NUM_ELEMENTS];
    let set = |f: &mut [f64; NUM_ELEMENTS], pairs: &[(Element, f64)]| {
        let sum: f64 = pairs.iter().map(|p| p.1).sum();
        for &(el, w) in pairs {
            f[el.idx()] += w / sum;
        }
    };
    match id {
        // Silicate stones: Flint (1), Obsidian (2), Quartz Sand (16), Pumice (17) -> SiO2
        1 | 2 | 16 | 17 => set(&mut f, &[(Element::Si, 28.085), (Element::O, 31.998)]),
        // Mafic/Granitic/Slate rocks: Basalt (3), Granite (4), Sandstone (5), Slate (7), Soapstone (18), Mica (19)
        3 => set(&mut f, &[(Element::Si, 24.0), (Element::O, 45.0), (Element::Fe, 10.0), (Element::Al, 8.0), (Element::Ca, 7.0), (Element::Mg, 6.0)]),
        4 | 5 | 7 | 19 => set(&mut f, &[(Element::Si, 32.0), (Element::O, 48.0), (Element::Al, 10.0), (Element::K, 5.0), (Element::Na, 5.0)]),
        18 => set(&mut f, &[(Element::Mg, 19.0), (Element::Si, 30.0), (Element::O, 50.0), (Element::H, 1.0)]),
        // Limestone / Marble / Chalk (6): CaCO3
        6 => set(&mut f, &[(Element::Ca, 40.078), (Element::C, 12.011), (Element::O, 47.997)]),
        // Raw Wet Clay (8): Kaolinite Al2Si2O5(OH)4
        8 => set(&mut f, &[(Element::Al, 53.964), (Element::Si, 56.170), (Element::O, 143.991), (Element::H, 4.032)]),
        // Fired ceramic / brick / glass (9..=15)
        9..=13 => set(&mut f, &[(Element::Al, 53.964), (Element::Si, 56.170), (Element::O, 111.993)]),
        14 | 15 => set(&mut f, &[(Element::Si, 34.0), (Element::O, 47.0), (Element::Na, 11.0), (Element::Ca, 8.0)]),
        // Water & Ice (21..=23): H2O
        21..=23 => return FRACS_WATER,
        // Ambient Air (25): N2
        25 => return FRACS_N2,
        // Plant structural carbohydrates: Hardwood (26), Softwood (27), Bamboo (28), Tinder (29), Peat/Soil organic (30),
        // Wild Grain (33), Edible Fruit (34), Herb (35), Toxic Plant (36), Bast Fiber (41), Cotton (44)
        // Pure stoichiometric cellulose/starch C6H10O5!
        26..=30 | 33..=36 | 41 | 44 => set(&mut f, &[
            (Element::C, 72.066), (Element::H, 10.0794), (Element::O, 79.995),
        ]),
        // Animal tissues: Meat (31, 32), Hide (38, 39), Sinew (42), Wool (43), Silk (45) -> C, H, O, N protein-carb
        31 | 32 | 38 | 39 | 42 | 43 | 45 => set(&mut f, &[
            (Element::C, 52.0), (Element::H, 7.0), (Element::O, 25.0), (Element::N, 16.0),
        ]),
        // Fats / Oils / Pitch / Wax / Latex (37, 46..=48): hydrocarbon/lipid rich C, H, O
        37 | 46..=48 => set(&mut f, &[
            (Element::C, 76.0), (Element::H, 12.0), (Element::O, 12.0),
        ]),
        // Bone / Antler (40): calcium phosphate + collagen
        40 => set(&mut f, &[
            (Element::Ca, 38.0), (Element::P, 18.0), (Element::O, 34.0), (Element::C, 8.0), (Element::H, 2.0),
        ]),
        // Charcoal / Soot / Coal / Coke / Graphite (55..=60): carbon-rich
        55..=59 => set(&mut f, &[(Element::C, 96.0), (Element::H, 2.0), (Element::O, 2.0)]),
        60 => set(&mut f, &[(Element::C, 85.0), (Element::H, 15.0)]),
        // Raw Ores (61..=74)
        61 => set(&mut f, &[(Element::Cu, 127.092), (Element::O, 47.997), (Element::C, 12.011), (Element::H, 2.016)]), // Malachite Cu2CO3(OH)2
        62 => set(&mut f, &[(Element::Sn, 118.71), (Element::O, 31.998)]), // Cassiterite SnO2
        63 => set(&mut f, &[(Element::Fe, 111.69), (Element::O, 47.997)]), // Hematite Fe2O3
        64 => set(&mut f, &[(Element::Fe, 167.535), (Element::O, 63.996)]), // Magnetite Fe3O4
        65 => set(&mut f, &[(Element::Pb, 207.2), (Element::S, 32.06)]), // Galena PbS
        66 => set(&mut f, &[(Element::Zn, 65.38), (Element::S, 32.06)]), // Sphalerite ZnS
        67 => set(&mut f, &[(Element::Al, 53.964), (Element::O, 47.997), (Element::H, 2.016)]), // Bauxite
        68 => set(&mut f, &[(Element::Ti, 47.867), (Element::Fe, 55.845), (Element::O, 47.997)]), // Ilmenite
        69 => set(&mut f, &[(Element::Ag, 90.0), (Element::S, 10.0)]),
        70 => set(&mut f, &[(Element::Au, 100.0)]),
        71 => set(&mut f, &[(Element::S, 100.0)]), // Native Sulfur
        72 => set(&mut f, &[(Element::Na, 22.990), (Element::Cl, 35.45)]), // Halite NaCl
        73 => set(&mut f, &[(Element::K, 39.098), (Element::N, 14.007), (Element::O, 47.997)]), // Saltpeter KNO3
        74 => set(&mut f, &[(Element::Cu, 63.546), (Element::Fe, 55.845), (Element::S, 64.12)]), // Chalcopyrite
        77..=80 => set(&mut f, &[(Element::Li, 8.0), (Element::Al, 20.0), (Element::Si, 30.0), (Element::O, 42.0)]), // Spodumene/Borax
        // Pure & alloy metals (81..=120)
        81 => set(&mut f, &[(Element::Cu, 100.0)]),
        82 => set(&mut f, &[(Element::Cu, 88.0), (Element::Sn, 12.0)]), // Bronze
        83 => set(&mut f, &[(Element::Cu, 70.0), (Element::Zn, 30.0)]), // Brass
        84 => set(&mut f, &[(Element::Sn, 100.0)]),
        85 => set(&mut f, &[(Element::Pb, 100.0)]),
        86 | 87 => set(&mut f, &[(Element::Fe, 99.8), (Element::C, 0.2)]), // Wrought iron
        88..=90 => set(&mut f, &[(Element::Fe, 99.1), (Element::C, 0.9)]), // Steel
        91 => set(&mut f, &[(Element::Fe, 96.5), (Element::C, 3.5)]), // Cast iron
        92 => set(&mut f, &[(Element::Al, 100.0)]),
        93 => set(&mut f, &[(Element::Ti, 100.0)]),
        94 => set(&mut f, &[(Element::Zn, 100.0)]),
        95 => set(&mut f, &[(Element::Ag, 100.0)]),
        96 => set(&mut f, &[(Element::Au, 100.0)]),
        97..=120 => set(&mut f, &[(Element::Ti, 50.0), (Element::Fe, 50.0)]),
        // Acids / Electrolytes (121..=130): aqueous H2SO4 / brine
        121..=125 => set(&mut f, &[(Element::H, 8.0), (Element::O, 68.0), (Element::S, 24.0)]),
        126..=130 => set(&mut f, &[(Element::H, 9.0), (Element::O, 71.0), (Element::Na, 8.0), (Element::Cl, 12.0)]),
        // Gases (131..=145)
        131 => return FRACS_O2,
        136 => return FRACS_CO2,
        132..=145 => return FRACS_N2,
        // Semiconductors (181..=200): Si + Dopant
        183 => set(&mut f, &[(Element::Si, 100.0)]),
        184 | 185 => set(&mut f, &[(Element::Si, 99.9), (Element::Dopant, 0.1)]),
        200 => set(&mut f, &[(Element::C, 100.0)]),
        _ => set(&mut f, &[(Element::Si, 46.7), (Element::O, 53.3)]),
    }
    f
}

/// Build a full `MatterSample` for a natural archetype ID, mass (kg), and temperature (K).
pub fn archetype_sample(id: u16, mass_kg: f64, temp_k: f64) -> MatterSample {
    let fracs = archetype_elem_fracs(id);
    let (bonds, phase, dopant_carrier, bio_toxin) = match id {
        1 | 2 | 16 | 17 | 3..=5 | 7 | 18 | 19 => (BondTopology::covalent_net(), PhaseState::Solid, 0.0, 0.0),
        6 | 8 | 61..=80 => (BondTopology::ionic(), PhaseState::Solid, 0.0, 0.0),
        9..=15 => (BondTopology::silicate_glass(), PhaseState::Solid, 0.0, 0.0),
        21 | 22 => (BondTopology::ionic(), PhaseState::Liquid, 0.0, 0.0),
        23 => (BondTopology::ionic(), PhaseState::Solid, 0.0, 0.0),
        25 | 131..=145 => (BondTopology::covalent_net(), PhaseState::Gas, 0.0, 0.0),
        26..=30 | 33..=35 | 41 | 44 => (BondTopology::carbohydrate(), PhaseState::Solid, 0.0, 0.0),
        36 => (BondTopology::carbohydrate(), PhaseState::Solid, 0.0, 0.85),
        31 | 32 | 38..=40 | 42 | 43 | 45 => (BondTopology::protein(), PhaseState::Solid, 0.0, 0.0),
        37 | 46..=48 => (BondTopology::lipid(), PhaseState::Solid, 0.0, 0.0),
        55..=60 => (BondTopology::hydrocarbon(), PhaseState::Solid, 0.0, 0.0),
        81..=120 => (BondTopology::metallic(), PhaseState::Solid, 0.0, 0.0),
        121..=130 => (BondTopology::ionic(), PhaseState::Liquid, 0.0, 0.0),
        183 => (BondTopology::covalent_net(), PhaseState::Solid, 0.0, 0.0),
        184 => (BondTopology::covalent_net(), PhaseState::Solid, -0.45, 0.0), // n-type Si
        185 => (BondTopology::covalent_net(), PhaseState::Solid, 0.45, 0.0),  // p-type Si
        200 => (BondTopology::covalent_net(), PhaseState::Solid, 0.0, 0.0),
        _ => (BondTopology::covalent_net(), PhaseState::Solid, 0.0, 0.0),
    };
    let mut s = MatterSample::from_fracs(fracs, mass_kg, bonds, phase, temp_k);
    s.dopant_carrier = dopant_carrier;
    s.bio_toxin_0_1 = bio_toxin;
    s.crystallinity = match id {
        // Soft edible parenchyma, flesh, fat, raw wet clay: low structural crystallinity.
        8 | 31 | 32 | 33 | 34 | 35 | 36 | 37 => 0.08,
        // Woody lignified stems, fibrous cordage, hide, sinew, wool, pitch/wax: high structural cross-linking.
        26..=30 | 38..=48 => 0.82,
        // Crystalline semiconductors, steel, magnetite, flint/obsidian.
        1 | 2 | 64 | 88..=90 | 183..=185 | 200 => 0.85,
        _ => 0.30,
    };
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alloy_hardening_emerges_from_elemental_composition() {
        let cu = MatterSample::pure_element(Element::Cu, 1.0, 300.0);
        let mut bronze = MatterSample::pure_element(Element::Cu, 0.88, 300.0);
        bronze.merge_from(&MatterSample::pure_element(Element::Sn, 0.12, 300.0));
        let p_cu = cu.derive_props();
        let p_bronze = bronze.derive_props();
        assert!(p_bronze.hardness_mohs > p_cu.hardness_mohs + 1.0, "bronze {} vs cu {}", p_bronze.hardness_mohs, p_cu.hardness_mohs);
        assert!(p_bronze.tensile_mpa > p_cu.tensile_mpa * 1.4);

        let fe = MatterSample::pure_element(Element::Fe, 1.0, 300.0);
        let mut steel = MatterSample::pure_element(Element::Fe, 0.991, 300.0);
        steel.merge_from(&MatterSample::pure_element(Element::C, 0.009, 300.0));
        steel.bonds = BondTopology::metallic();
        steel.crystallinity = 0.9;
        let p_fe = fe.derive_props();
        let p_steel = steel.derive_props();
        assert!(p_steel.hardness_mohs > p_fe.hardness_mohs + 2.0, "steel {} vs fe {}", p_steel.hardness_mohs, p_fe.hardness_mohs);
    }

    #[test]
    fn cu_zn_galvanic_potential_emerges_from_element_standards() {
        let cu = MatterSample::pure_element(Element::Cu, 1.0, 300.0);
        let zn = MatterSample::pure_element(Element::Zn, 1.0, 300.0);
        let v = (cu.std_potential_v() - zn.std_potential_v()).abs();
        assert!((v - 1.10).abs() < 0.05, "Cu-Zn open-circuit voltage = {v} V");
    }

    #[test]
    fn hess_law_gives_zero_chemical_energy_for_fully_oxidized_products() {
        let co2 = archetype_sample(136, 1.0, 300.0);
        let h2o = archetype_sample(21, 1.0, 300.0);
        let sio2 = archetype_sample(1, 1.0, 300.0);
        let fe2o3 = archetype_sample(63, 1.0, 300.0);
        assert!(co2.chemical_energy_j().abs() < 1e-3, "CO2 E = {}", co2.chemical_energy_j());
        assert!(h2o.chemical_energy_j().abs() < 1e-3, "H2O E = {}", h2o.chemical_energy_j());
        assert!(sio2.chemical_energy_j().abs() < 1e-3, "SiO2 E = {}", sio2.chemical_energy_j());
        assert!(fe2o3.chemical_energy_j().abs() < 1e-3, "Fe2O3 E = {}", fe2o3.chemical_energy_j());

        let wood = archetype_sample(26, 1.0, 300.0);
        assert!(wood.chemical_energy_j() > 14.0e6 && wood.chemical_energy_j() < 18.0e6, "wood E = {}", wood.chemical_energy_j());
        let charcoal = MatterSample::pure_element(Element::C, 1.0, 300.0);
        assert!((charcoal.chemical_energy_j() - 32.79e6).abs() < 1e5);
    }
}
