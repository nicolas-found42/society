//! Pre-reduced Gibbs free-energy and Quasi-Steady-State (QSS) thermodynamic reaction manifolds
//! operating directly on 24-element [`MatterSample`] states (Issue #52 Phase 2, US #17).
//!
//! Every reaction strictly conserves:
//! - **All 24 elemental masses individually** (`sum_in[e] == sum_out[e]` to exact `i128` micrograms),
//! - **Total energy** (`ΔH_sensible = E_chem(inputs) - E_chem(outputs)` via Hess's law).

use crate::elements::{
    BondTopology, CO2_C_FRAC, CO2_O_FRAC, ELEMENT_SPECS, Element, H2O_H_FRAC, H2O_O_FRAC,
    MatterSample, PhaseState, chemical_energy_from_elements,
};
use soc_core::{NUM_ELEMENTS, kg_to_ug};

/// Class of passive thermodynamic transformation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReactionKind {
    OxidationCombustion,
    PyrolysisCharring,
    CarbothermicReduction,
    CarbonateCalcination,
    SilicateSinteringVitrification,
    AqueousDissolutionPrecipitation,
    AcidBaseEtching,
    GalvanicCorrosion,
    EnzymaticFermentation,
    AlloyMixing,
}

/// Exact conserved gas/fluid exchange produced by a Gibbs/QSS reaction step.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GasExchange {
    /// Net O2 consumed (`< 0`) or released (`> 0`) in kg.
    pub delta_o2_kg: f64,
    /// Net CO2 released (`> 0`) or consumed (`< 0`) in kg.
    pub delta_co2_kg: f64,
    /// Net H2O vapor/liquid released (`> 0`) or consumed (`< 0`) in kg.
    pub delta_h2o_kg: f64,
    /// Net N2 released (`> 0`) in kg (from protein/nitrate oxidation).
    pub delta_n2_kg: f64,
    /// Net carbon soot/particulate released (`> 0`) in kg.
    pub delta_soot_kg: f64,
    /// Net chemical enthalpy converted into sensible heat (J; negative = endothermic).
    pub heat_released_j: f64,
    /// Which reaction class fired, if any.
    pub kind: Option<ReactionKind>,
}

impl GasExchange {
    /// Net elemental mass entering/leaving the gas/atmosphere reservoirs (kg).
    pub fn elem_deltas_kg(&self) -> [f64; NUM_ELEMENTS] {
        let mut d = [0.0; NUM_ELEMENTS];
        d[Element::O as usize] += self.delta_o2_kg + self.delta_co2_kg * CO2_O_FRAC + self.delta_h2o_kg * H2O_O_FRAC;
        d[Element::C as usize] += self.delta_co2_kg * CO2_C_FRAC + self.delta_soot_kg;
        d[Element::H as usize] += self.delta_h2o_kg * H2O_H_FRAC;
        d[Element::N as usize] += self.delta_n2_kg;
        d
    }
}

/// Verify exact 24-element conservation in `i128` micrograms between `(before_samples)` and
/// `(after_samples, gas_exchange)`. Returns the worst elemental drift in µg (0 or ≤ 2 rounding µg).
pub fn max_elemental_drift_ug(
    before: &[&MatterSample],
    after: &[&MatterSample],
    gas: &GasExchange,
) -> i128 {
    let mut in_kg = [0.0f64; NUM_ELEMENTS];
    let mut out_kg = gas.elem_deltas_kg();
    for s in before {
        for (dst, &src) in in_kg.iter_mut().zip(s.elem_kg.iter()) {
            *dst += src;
        }
    }
    for s in after {
        for (dst, &src) in out_kg.iter_mut().zip(s.elem_kg.iter()) {
            *dst += src;
        }
    }
    let mut worst = 0i128;
    for i in 0..NUM_ELEMENTS {
        let d = (kg_to_ug(out_kg[i]) - kg_to_ug(in_kg[i])).abs();
        if d > worst {
            worst = d;
        }
    }
    worst
}

/// Manifold 1 — **Oxidation / Combustion:** Oxidize up to `burn_frac` of a combustible `MatterSample`
/// using up to `avail_o2_kg` from ambient air. Strictly conserves all 24 elements and Hess enthalpy!
/// Mineral elements (Ca, K, Si, Fe, etc.) stay behind in the solid sample as ash.
pub fn step_oxidation(
    sample: &mut MatterSample,
    avail_o2_kg: f64,
    burn_frac: f64,
) -> GasExchange {
    let f = burn_frac.clamp(0.0, 1.0);
    if f <= 0.0 || avail_o2_kg <= 1e-12 || sample.total_kg() <= 1e-12 {
        return GasExchange::default();
    }
    let e_before = sample.chemical_energy_j();
    if e_before <= 1e-3 {
        return GasExchange::default();
    }
    // Stoichiometric O needed to burn C + H (less O already bound in organic fraction).
    let c_cand = sample.elem_kg[Element::C as usize] * f;
    let h_cand = sample.elem_kg[Element::H as usize] * f;
    let n_cand = sample.elem_kg[Element::N as usize] * f;
    let o_in_org = (sample.elem_kg[Element::O as usize] * f * sample.bonds.organic_frac() as f64)
        .min(c_cand * ELEMENT_SPECS[Element::C as usize].o_per_kg_oxidized
            + h_cand * ELEMENT_SPECS[Element::H as usize].o_per_kg_oxidized);

    let o_req_full = (c_cand * ELEMENT_SPECS[Element::C as usize].o_per_kg_oxidized
        + h_cand * ELEMENT_SPECS[Element::H as usize].o_per_kg_oxidized
        - o_in_org)
        .max(0.0);
    if o_req_full <= 1e-12 {
        return GasExchange::default();
    }
    let scale = (avail_o2_kg / o_req_full).clamp(0.0, 1.0);
    let c_burn = c_cand * scale;
    let h_burn = h_cand * scale;
    let n_burn = n_cand * scale;
    let o_from_sample = o_in_org * scale;
    let o_from_air = o_req_full * scale;

    // Exact mass conservation:
    // C -> CO2 (uses C * 2.66406 kg O)
    // H -> H2O (uses H * 7.93648 kg O)
    // N -> N2
    let co2_kg = c_burn / CO2_C_FRAC;
    let h2o_kg = h_burn / H2O_H_FRAC;

    sample.elem_kg[Element::C as usize] -= c_burn;
    sample.elem_kg[Element::H as usize] -= h_burn;
    sample.elem_kg[Element::N as usize] -= n_burn;
    sample.elem_kg[Element::O as usize] -= o_from_sample;
    for x in &mut sample.elem_kg {
        if *x < 0.0 {
            *x = 0.0;
        }
    }

    let e_after = sample.chemical_energy_j();
    let heat_j = (e_before - e_after).max(0.0);
    GasExchange {
        delta_o2_kg: -o_from_air,
        delta_co2_kg: co2_kg,
        delta_h2o_kg: h2o_kg,
        delta_n2_kg: n_burn,
        delta_soot_kg: 0.0,
        heat_released_j: heat_j,
        kind: Some(ReactionKind::OxidationCombustion),
    }
}

/// Manifold 2 — **Pyrolysis / Charring:** Oxygen-starved heating (`T >= 520 K`) of carbohydrate/organic
/// solids drives off `H2O` (and small `CO2` if O exceeds H2O stoichiometry), enriching carbon
/// into dense `hydrocarbon` charcoal (`C6H10O5 -> 6C + 5H2O`). Conserves H, C, O to 0 µg!
pub fn step_pyrolysis(sample: &mut MatterSample, temp_k: f64, dt_s: f64) -> GasExchange {
    if temp_k < 520.0 || dt_s <= 0.0 || sample.bonds.organic_frac() < 0.25 {
        return GasExchange::default();
    }
    let h_kg = sample.elem_kg[Element::H as usize];
    let o_kg = sample.elem_kg[Element::O as usize];
    let c_kg = sample.elem_kg[Element::C as usize];
    if h_kg <= 1e-9 || o_kg <= 1e-9 || c_kg <= 1e-9 {
        return GasExchange::default();
    }
    // Arrhenius QSS rate: finishes in ~20-40 minutes at 650 K.
    let rate = (1.0 - (-dt_s * ((temp_k - 500.0) / 150.0).clamp(0.05, 6.0) / 1200.0).exp()).clamp(0.0, 0.95);
    let e_before = sample.chemical_energy_j();

    // Form H2O from available H and O inside the organic solid.
    let h_max_from_o = o_kg * (H2O_H_FRAC / H2O_O_FRAC);
    let h_out = h_kg.min(h_max_from_o) * rate;
    let o_out_h2o = h_out * (H2O_O_FRAC / H2O_H_FRAC);
    let h2o_kg = h_out + o_out_h2o;

    // Any leftover excess organic O leaves with C as CO2.
    let o_rem = (o_kg - o_out_h2o).max(0.0);
    let c_max_from_o = o_rem * (CO2_C_FRAC / CO2_O_FRAC);
    let c_out = (c_kg * 0.15).min(c_max_from_o) * rate;
    let o_out_co2 = c_out * (CO2_O_FRAC / CO2_C_FRAC);
    let co2_kg = c_out + o_out_co2;

    if h2o_kg + co2_kg <= 1e-12 {
        return GasExchange::default();
    }

    sample.elem_kg[Element::H as usize] = (sample.elem_kg[Element::H as usize] - h_out).max(0.0);
    sample.elem_kg[Element::O as usize] = (sample.elem_kg[Element::O as usize] - o_out_h2o - o_out_co2).max(0.0);
    sample.elem_kg[Element::C as usize] = (sample.elem_kg[Element::C as usize] - c_out).max(0.0);
    // Shift bond topology toward dense carbonized hydrocarbon/charcoal!
    sample.bonds = sample.bonds.blend(1.0 - rate as f32, &BondTopology::hydrocarbon(), rate as f32);

    let e_after = sample.chemical_energy_j();
    GasExchange {
        delta_o2_kg: 0.0,
        delta_co2_kg: co2_kg,
        delta_h2o_kg: h2o_kg,
        delta_n2_kg: 0.0,
        delta_soot_kg: 0.0,
        heat_released_j: e_before - e_after,
        kind: Some(ReactionKind::PyrolysisCharring),
    }
}

/// Manifold 3 — **Carbothermic Ore Reduction (Smelting):** Ellingham-governed reduction of metal oxides
/// (`PbO > 750 K`, `CuO/Malachite > 950 K`, `SnO2 > 1050 K`, `ZnO > 1180 K`, `Fe2O3/Fe3O4 > 1250 K`)
/// in thermal contact with carbon reducer `reducer`.
/// Strictly conserves all 24 elements (`M`, `O`, `C`) and Hess enthalpy (endothermic for Fe,
/// drawing furnace sensible heat from `ore` + `reducer`!).
pub fn step_carbothermic_reduction(
    ore: &mut MatterSample,
    reducer: &mut MatterSample,
    temp_k: f64,
    dt_s: f64,
) -> GasExchange {
    if temp_k < 750.0 || dt_s <= 0.0 || ore.bonds.metallic > 0.85 {
        return GasExchange::default();
    }
    let avail_c = reducer.elem_kg[Element::C as usize];
    let ore_o = ore.elem_kg[Element::O as usize];
    if avail_c <= 1e-9 || ore_o <= 1e-9 {
        return GasExchange::default();
    }

    // Ellingham reduction activation temperatures for each reducible metal oxide:
    const REDUCIBLE: [(Element, f64); 5] = [
        (Element::Pb, 750.0),
        (Element::Cu, 950.0),
        (Element::Sn, 1050.0),
        (Element::Zn, 1180.0),
        (Element::Fe, 1250.0),
    ];

    // Total oxygen bound to currently-activated reducible metals.
    let mut o_reducible = 0.0;
    let mut min_t_act = f64::INFINITY;
    for &(el, t_act) in &REDUCIBLE {
        if temp_k >= t_act {
            let m = ore.elem_kg[el.idx()];
            if m > 1e-9 {
                o_reducible += m * el.spec().o_per_kg_oxidized;
                min_t_act = min_t_act.min(t_act);
            }
        }
    }
    // Also strip carbonate CO2 from carbonate ores like Malachite Cu2CO3(OH)2!
    let o_target = o_reducible.min(ore_o);
    if o_target <= 1e-9 {
        return GasExchange::default();
    }

    let rate = (1.0 - (-dt_s * ((temp_k - min_t_act + 50.0) / 250.0).clamp(0.1, 8.0) / 900.0).exp())
        .clamp(0.0, 0.98);

    // Stoichiometry: C + 2 O -> CO2 (C/O = CO2_C_FRAC / CO2_O_FRAC = 0.37536).
    let c_per_o = CO2_C_FRAC / CO2_O_FRAC;
    let o_max_by_c = avail_c / c_per_o;
    let o_removed = (o_target * rate).min(o_max_by_c);
    if o_removed <= 1e-12 {
        return GasExchange::default();
    }

    // Check endothermic enthalpy budget: do not freeze the sample below 250 K!
    let c_used = o_removed * c_per_o;
    let e_before = ore.chemical_energy_j() + reducer.chemical_energy_j();
    let mut test_ore = ore.elem_kg;
    let mut test_red = reducer.elem_kg;
    test_ore[Element::O as usize] = (test_ore[Element::O as usize] - o_removed).max(0.0);
    test_red[Element::C as usize] = (test_red[Element::C as usize] - c_used).max(0.0);
    let e_after = chemical_energy_from_elements(&test_ore) + chemical_energy_from_elements(&test_red);
    let heat_j = e_before - e_after;
    let avail_sensible = (ore.enthalpy_j + reducer.enthalpy_j)
        - 400.0 * (ore.heat_capacity_j_k() + reducer.heat_capacity_j_k());
    let throttle = if heat_j < 0.0 && (-heat_j) > avail_sensible.max(0.0) {
        (avail_sensible.max(0.0) / (-heat_j)).clamp(0.0, 1.0)
    } else {
        1.0
    };
    if throttle <= 1e-6 {
        return GasExchange::default();
    }

    let o_actual = o_removed * throttle;
    let c_actual = c_used * throttle;
    let co2_kg = o_actual + c_actual;

    // Also drive off any bound OH/CO3 H2O in basic carbonate ores (e.g. Malachite) conserving H & O!
    let ore_h = ore.elem_kg[Element::H as usize];
    let ore_o_rem = (ore.elem_kg[Element::O as usize] - o_actual).max(0.0);
    let h_drive = ore_h.min(ore_o_rem * (H2O_H_FRAC / H2O_O_FRAC)) * rate * throttle;
    let o_drive_h2o = h_drive * (H2O_O_FRAC / H2O_H_FRAC);
    let h2o_kg = h_drive + o_drive_h2o;

    ore.elem_kg[Element::O as usize] = (ore.elem_kg[Element::O as usize] - o_actual - o_drive_h2o).max(0.0);
    ore.elem_kg[Element::H as usize] = (ore.elem_kg[Element::H as usize] - h_drive).max(0.0);
    reducer.elem_kg[Element::C as usize] = (reducer.elem_kg[Element::C as usize] - c_actual).max(0.0);

    // Transition reduced ore bonds smoothly to metallic as oxygen fraction drops!
    let metal_kg: f64 = REDUCIBLE.iter().map(|&(el, _)| ore.elem_kg[el.idx()]).sum();
    let reduced_frac = (metal_kg / ore.total_kg().max(1e-12)).clamp(0.0, 1.0) as f32;
    let metal_bond_target = ((reduced_frac - 0.55) / 0.35).clamp(0.0, 1.0);
    if metal_bond_target > ore.bonds.metallic {
        ore.bonds = ore.bonds.blend(1.0 - metal_bond_target, &BondTopology::metallic(), metal_bond_target);
    }

    let final_e_after = ore.chemical_energy_j() + reducer.chemical_energy_j();
    GasExchange {
        delta_o2_kg: 0.0,
        delta_co2_kg: co2_kg,
        delta_h2o_kg: h2o_kg,
        delta_n2_kg: 0.0,
        delta_soot_kg: 0.0,
        heat_released_j: e_before - final_e_after,
        kind: Some(ReactionKind::CarbothermicReduction),
    }
}

/// Manifold 4 — **Carbonate Calcination:** `CaCO3` heated above `1100 K` decomposes into `CaO` (quicklime) + `CO2` gas.
pub fn step_calcination(sample: &mut MatterSample, temp_k: f64, dt_s: f64) -> GasExchange {
    if temp_k < 1100.0 || dt_s <= 0.0 || sample.bonds.ionic < 0.4 {
        return GasExchange::default();
    }
    let ca = sample.elem_kg[Element::Ca as usize];
    let c = sample.elem_kg[Element::C as usize];
    let o = sample.elem_kg[Element::O as usize];
    if ca <= 1e-9 || c <= 1e-9 || o <= 1e-9 {
        return GasExchange::default();
    }
    let rate = (1.0 - (-dt_s * ((temp_k - 1080.0) / 200.0).clamp(0.05, 5.0) / 1800.0).exp()).clamp(0.0, 0.95);
    // CaCO3 -> CaO + CO2: leave Ca * 0.3992 kg O for CaO; drive off C + 2O as CO2.
    let o_excess = (o - ca * Element::Ca.spec().o_per_kg_oxidized).max(0.0);
    let c_max = c.min(o_excess * (CO2_C_FRAC / CO2_O_FRAC));
    let c_out = c_max * rate;
    let o_out = c_out * (CO2_O_FRAC / CO2_C_FRAC);
    if c_out <= 1e-12 {
        return GasExchange::default();
    }
    let e_before = sample.chemical_energy_j();
    sample.elem_kg[Element::C as usize] = (sample.elem_kg[Element::C as usize] - c_out).max(0.0);
    sample.elem_kg[Element::O as usize] = (sample.elem_kg[Element::O as usize] - o_out).max(0.0);
    let e_after = sample.chemical_energy_j();
    GasExchange {
        delta_co2_kg: c_out + o_out,
        heat_released_j: e_before - e_after,
        kind: Some(ReactionKind::CarbonateCalcination),
        ..Default::default()
    }
}

/// Manifold 5 — **Silicate Sintering & Vitrification:** Heating hydrated aluminosilicate clay (`Al, Si, O, H`)
/// above `900 K` drives off structural `H2O` and fuses bonds into watertight `silicate_glass`/ceramic;
/// heating `SiO2` (+ optional `Na/Ca` flux) above `1550 K` vitrifies into transparent glass.
pub fn step_sintering_vitrification(sample: &mut MatterSample, temp_k: f64, dt_s: f64) -> GasExchange {
    if temp_k < 900.0 || dt_s <= 0.0 {
        return GasExchange::default();
    }
    let si = sample.elem_kg[Element::Si as usize];
    let o = sample.elem_kg[Element::O as usize];
    if si <= 1e-9 || o <= 1e-9 || sample.bonds.metallic > 0.3 {
        return GasExchange::default();
    }
    let rate = (1.0 - (-dt_s * ((temp_k - 880.0) / 300.0).clamp(0.05, 8.0) / 1800.0).exp()).clamp(0.0, 0.98);
    let e_before = sample.chemical_energy_j();

    // Drive off structural hydroxyl H2O from wet clay minerals.
    let h = sample.elem_kg[Element::H as usize];
    let h_out = h.min(o * (H2O_H_FRAC / H2O_O_FRAC)) * rate;
    let o_out = h_out * (H2O_O_FRAC / H2O_H_FRAC);
    sample.elem_kg[Element::H as usize] = (sample.elem_kg[Element::H as usize] - h_out).max(0.0);
    sample.elem_kg[Element::O as usize] = (sample.elem_kg[Element::O as usize] - o_out).max(0.0);

    // Fuse into silicate_glass / ceramic (higher T -> vitrified glass).
    let target = if temp_k >= 1550.0 {
        BondTopology::silicate_glass()
    } else {
        BondTopology {
            silicate_glass: 0.65,
            covalent_net: 0.35,
            ..BondTopology::silicate_glass()
        }
    };
    sample.bonds = sample.bonds.blend(1.0 - rate as f32, &target, rate as f32);
    sample.crystallinity = (sample.crystallinity + 0.3 * rate as f32).clamp(0.0, 1.0);

    let e_after = sample.chemical_energy_j();
    GasExchange {
        delta_h2o_kg: h_out + o_out,
        heat_released_j: e_before - e_after,
        kind: Some(ReactionKind::SilicateSinteringVitrification),
        ..Default::default()
    }
}

/// Manifold 6 — **Aqueous Dissolution:** Transfers soluble ionic salt/acid fraction (`Na, K, Cl, S, Ca`)
/// from a solid into a contacting aqueous `solvent` sample, raising electrolyte conductivity
/// cleanly while conserving all 24 elements!
pub fn step_aqueous_dissolution(
    solid: &mut MatterSample,
    solvent: &mut MatterSample,
    temp_k: f64,
    dt_s: f64,
) -> f64 {
    if solvent.phase != PhaseState::Liquid || dt_s <= 0.0 || solid.total_kg() <= 1e-12 {
        return 0.0;
    }
    let soluble_elems = [Element::Na, Element::K, Element::Cl, Element::S, Element::N];
    let soluble_kg: f64 = soluble_elems.iter().map(|&e| solid.elem_kg[e.idx()]).sum();
    if soluble_kg <= 1e-9 || solid.bonds.ionic < 0.3 {
        return 0.0;
    }
    let rate = (1.0 - (-dt_s * (temp_k / 300.0).clamp(0.2, 4.0) / 600.0).exp()).clamp(0.0, 0.5);
    // Solubility cap: up to 35% of solvent mass in dissolved salts.
    let cap = (solvent.total_kg() * 0.35).max(0.0);
    let frac = (rate * (cap / soluble_kg.max(1e-9)).min(1.0)).clamp(0.0, 0.5);
    if frac <= 1e-9 {
        return 0.0;
    }
    let dissolved = solid.split_fraction(frac);
    let m = dissolved.total_kg();
    solvent.merge_from(&dissolved);
    solvent.phase = PhaseState::Liquid;
    m
}

/// Manifold 7 — **Acid / Base Etching:** Oxidizing ionic fluid (`H2SO4`, `HCl`, `HNO3`) dissolves surface
/// mass from a contacting metal/mineral/silicon part proportionally to redox potential gap & T.
pub fn step_acid_etching(
    etchant: &mut MatterSample,
    target: &mut MatterSample,
    temp_k: f64,
    dt_s: f64,
) -> f64 {
    if etchant.phase != PhaseState::Liquid || dt_s <= 0.0 || target.total_kg() <= 1e-12 {
        return 0.0;
    }
    let pe = etchant.derive_props();
    let pt = target.derive_props();
    let rx_gap = (pe.rx_polarity - pt.rx_polarity).abs();
    if pe.rx_polarity * pt.rx_polarity >= 0.0 || rx_gap < 0.20 || temp_k < 260.0 {
        return 0.0;
    }
    let rate = (f64::from(rx_gap) * ((temp_k - 250.0) / 400.0).clamp(0.05, 5.0) * dt_s / 3600.0)
        .clamp(0.0, 0.15);
    let etched = target.split_fraction(rate);
    let m = etched.total_kg();
    etchant.merge_from(&etched);
    etchant.phase = PhaseState::Liquid;
    m
}

/// Manifold 8 — **Galvanic / Moist Air Corrosion:** Slow oxidation of reactive metallic solids (`Fe, Zn, Cu`)
/// in moist O2 air, conserving exact metal + oxygen mass and Hess enthalpy!
pub fn step_corrosion(
    sample: &mut MatterSample,
    avail_o2_kg: f64,
    moisture_0_1: f32,
    dt_s: f64,
) -> GasExchange {
    if sample.bonds.metallic < 0.3 || moisture_0_1 < 0.1 || avail_o2_kg <= 1e-12 || dt_s <= 0.0 {
        return GasExchange::default();
    }
    // Noble metals (Au, Ag) resist corrosion; Fe & Zn corrode faster than Cu.
    let reactive_kg = sample.elem_kg[Element::Fe as usize]
        + sample.elem_kg[Element::Zn as usize] * 0.8
        + sample.elem_kg[Element::Cu as usize] * 0.15;
    if reactive_kg <= 1e-9 {
        return GasExchange::default();
    }
    let e_before = sample.chemical_energy_j();
    let o_need_max = sample.elem_kg[Element::Fe as usize] * Element::Fe.spec().o_per_kg_oxidized
        + sample.elem_kg[Element::Zn as usize] * Element::Zn.spec().o_per_kg_oxidized
        + sample.elem_kg[Element::Cu as usize] * Element::Cu.spec().o_per_kg_oxidized;
    let o_missing = (o_need_max - sample.elem_kg[Element::O as usize]).max(0.0);
    if o_missing <= 1e-12 {
        return GasExchange::default();
    }
    // ~5% per month when continuously wet.
    let rate = (f64::from(moisture_0_1) * dt_s / (30.0 * 86_400.0) * 0.05).clamp(0.0, 0.1);
    let o_added = (o_missing * rate).min(avail_o2_kg);
    sample.elem_kg[Element::O as usize] += o_added;
    let rust_frac = (o_added / o_need_max.max(1e-12)).clamp(0.0, 1.0) as f32;
    sample.bonds = sample.bonds.blend(1.0 - rust_frac, &BondTopology::ionic(), rust_frac);
    let e_after = sample.chemical_energy_j();
    GasExchange {
        delta_o2_kg: -o_added,
        heat_released_j: (e_before - e_after).max(0.0),
        kind: Some(ReactionKind::GalvanicCorrosion),
        ..Default::default()
    }
}

/// Manifold 9 — **Enzymatic Fermentation:** Moist carbohydrate (`285..315 K`) converts into ethanol/organic
/// acid (`hydrocarbon` bond shift) + `CO2` gas (`C6H12O6 -> 2 C2H5OH + 2 CO2`), conserving C, H, O!
pub fn step_fermentation(
    sample: &mut MatterSample,
    moisture_0_1: f32,
    temp_k: f64,
    dt_s: f64,
) -> GasExchange {
    if sample.bonds.carbohydrate < 0.25 || moisture_0_1 < 0.25 || !(282.0..=318.0).contains(&temp_k) || dt_s <= 0.0 {
        return GasExchange::default();
    }
    let c = sample.elem_kg[Element::C as usize];
    let o = sample.elem_kg[Element::O as usize];
    if c <= 1e-9 || o <= 1e-9 {
        return GasExchange::default();
    }
    let rate = (1.0 - (-dt_s / (2.0 * 86_400.0)).exp()).clamp(0.0, 0.5);
    // Up to 1/3 of carbohydrate C and 2/3 of O leave as CO2, enriching remaining C-H into ethanol/acid!
    let c_max = (c * 0.30).min(o * 0.60 * (CO2_C_FRAC / CO2_O_FRAC));
    let c_out = c_max * rate;
    let o_out = c_out * (CO2_O_FRAC / CO2_C_FRAC);
    if c_out <= 1e-12 {
        return GasExchange::default();
    }
    let e_before = sample.chemical_energy_j();
    sample.elem_kg[Element::C as usize] = (sample.elem_kg[Element::C as usize] - c_out).max(0.0);
    sample.elem_kg[Element::O as usize] = (sample.elem_kg[Element::O as usize] - o_out).max(0.0);
    sample.bonds = sample.bonds.blend(1.0 - rate as f32, &BondTopology::hydrocarbon(), rate as f32);
    let e_after = sample.chemical_energy_j();
    GasExchange {
        delta_co2_kg: c_out + o_out,
        heat_released_j: (e_before - e_after).max(0.0),
        kind: Some(ReactionKind::EnzymaticFermentation),
        ..Default::default()
    }
}

/// Manifold 10 — **Molten / Hot Alloy Mixing:** Two metallic (or metal + carbon) samples at or above
/// diffusion/melting temperature exchange a fraction of mass & enthalpy into a homogeneous alloy
/// (e.g. `Cu + Sn -> Bronze`, `Fe + C -> Steel`), conserving all 24 elements identically!
pub fn step_alloy_mixing(
    host: &mut MatterSample,
    solute: &mut MatterSample,
    temp_k: f64,
    dt_s: f64,
) -> f64 {
    if dt_s <= 0.0 || host.total_kg() <= 1e-12 || solute.total_kg() <= 1e-12 {
        return 0.0;
    }
    let p_host = host.derive_props();
    let p_solute = solute.derive_props();
    let t_diff = p_host.thermal_ceiling_k.min(p_solute.thermal_ceiling_k) * 0.72;
    if temp_k < f64::from(t_diff) || host.bonds.metallic < 0.5 {
        return 0.0;
    }
    let rate = (1.0 - (-dt_s / 600.0).exp()).clamp(0.0, 1.0);
    let slice = solute.split_fraction(rate);
    let moved = slice.total_kg();
    host.merge_from(&slice);
    // Alloyed carbon/tin enters metallic crystal lattice!
    host.bonds = BondTopology::metallic();
    moved
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elements::archetype_sample;

    #[test]
    fn pyrolysis_conserves_every_element_and_raises_energy_density() {
        let mut wood = archetype_sample(26, 1.0, 680.0);
        let before = wood;
        let e_dens_before = wood.chemical_energy_j() / wood.total_kg();
        let ex = step_pyrolysis(&mut wood, 680.0, 3600.0);
        assert_eq!(ex.kind, Some(ReactionKind::PyrolysisCharring));
        assert!(max_elemental_drift_ug(&[&before], &[&wood], &ex) <= 2);
        let e_dens_after = wood.chemical_energy_j() / wood.total_kg();
        assert!(e_dens_after > e_dens_before * 1.4, "charcoal energy density {e_dens_after} vs wood {e_dens_before}");
    }

    #[test]
    fn carbothermic_smelting_reduces_copper_and_iron_conserving_all_elements() {
        // Copper (Malachite) at 1100 K
        let mut malachite = archetype_sample(61, 1.0, 1100.0);
        let mut charcoal = MatterSample::pure_element(Element::C, 0.5, 1100.0);
        let b_ore = malachite;
        let b_red = charcoal;
        let ex = step_carbothermic_reduction(&mut malachite, &mut charcoal, 1100.0, 3600.0);
        assert_eq!(ex.kind, Some(ReactionKind::CarbothermicReduction));
        assert!(max_elemental_drift_ug(&[&b_ore, &b_red], &[&malachite, &charcoal], &ex) <= 2);
        assert!(malachite.bonds.metallic > 0.6, "malachite should reduce to metallic copper");

        // Iron (Hematite) does NOT reduce at 1100 K, DOES reduce at 1500 K!
        let mut hematite = archetype_sample(63, 1.0, 1100.0);
        let mut coke = MatterSample::pure_element(Element::C, 0.5, 1100.0);
        let ex_cold = step_carbothermic_reduction(&mut hematite, &mut coke, 1100.0, 3600.0);
        assert!(ex_cold.kind.is_none());

        hematite.enthalpy_j = hematite.heat_capacity_j_k() * 1550.0;
        coke.enthalpy_j = coke.heat_capacity_j_k() * 1550.0;
        let b_h = hematite;
        let b_c = coke;
        let ex_hot = step_carbothermic_reduction(&mut hematite, &mut coke, 1550.0, 3600.0);
        assert_eq!(ex_hot.kind, Some(ReactionKind::CarbothermicReduction));
        assert!(max_elemental_drift_ug(&[&b_h, &b_c], &[&hematite, &coke], &ex_hot) <= 2);
        assert!(hematite.bonds.metallic > 0.6, "hematite should reduce to metallic iron at 1550 K");
        assert!(ex_hot.heat_released_j < 0.0, "iron reduction is endothermic");
    }

    #[test]
    fn clay_sintering_and_limestone_calcination_conserve_all_elements() {
        let mut clay = archetype_sample(8, 1.0, 1100.0);
        let b_clay = clay;
        let h_before = clay.derive_props().hardness_mohs;
        let ex = step_sintering_vitrification(&mut clay, 1150.0, 7200.0);
        assert_eq!(ex.kind, Some(ReactionKind::SilicateSinteringVitrification));
        assert!(max_elemental_drift_ug(&[&b_clay], &[&clay], &ex) <= 2);
        assert!(clay.derive_props().hardness_mohs > h_before + 2.0);

        let mut lime = archetype_sample(6, 1.0, 1200.0);
        let b_lime = lime;
        let ex_c = step_calcination(&mut lime, 1250.0, 7200.0);
        assert_eq!(ex_c.kind, Some(ReactionKind::CarbonateCalcination));
        assert!(max_elemental_drift_ug(&[&b_lime], &[&lime], &ex_c) <= 2);
        assert!(ex_c.delta_co2_kg > 0.3);
    }

    #[test]
    fn oxidation_and_fermentation_conserve_every_element_exactly() {
        let mut wood = archetype_sample(26, 1.0, 600.0);
        let b = wood;
        let ex = step_oxidation(&mut wood, 5.0, 1.0);
        assert_eq!(ex.kind, Some(ReactionKind::OxidationCombustion));
        assert!(max_elemental_drift_ug(&[&b], &[&wood], &ex) <= 2);
        assert!(ex.heat_released_j > 14.0e6);

        let mut fruit = archetype_sample(34, 1.0, 300.0);
        let bf = fruit;
        let exf = step_fermentation(&mut fruit, 0.8, 300.0, 86_400.0);
        assert_eq!(exf.kind, Some(ReactionKind::EnzymaticFermentation));
        assert!(max_elemental_drift_ug(&[&bf], &[&fruit], &exf) <= 2);
        assert!(exf.delta_co2_kg > 0.05);
    }
}
