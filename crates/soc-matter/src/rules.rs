use crate::mix::MaterialProps;

/// Effective electrical conductivity (log10 S/m), including the NbTi superconductor rule (material 120 below 9.2 K).
#[inline]
pub fn effective_electrical_cond(mat_id: u16, props: &MaterialProps, temp_k: f32) -> f32 {
    if mat_id == 120 && temp_k < 9.2 {
        15.0
    } else {
        props.log10_elec_cond_s_m
    }
}

/// Battery rule (materials_spec.md):
/// Two conductors (logσe >= 1.0) with different Rx in a fluid (H == 0.0) with logσe > -1.0
/// produce an open-circuit voltage proportional to |Rx_a - Rx_b|.
pub fn battery_voltage_v(
    anode: &MaterialProps,
    cathode: &MaterialProps,
    electrolyte: &MaterialProps,
) -> f32 {
    let is_fluid = electrolyte.hardness_mohs == 0.0;
    let is_electrolyte = electrolyte.log10_elec_cond_s_m > -1.0;
    let conductors_ok = anode.log10_elec_cond_s_m >= 1.0 && cathode.log10_elec_cond_s_m >= 1.0;
    if !is_fluid || !is_electrolyte || !conductors_ok {
        return 0.0;
    }
    let rx_gap = (anode.rx_polarity - cathode.rx_polarity).abs();
    // Physical scaling: Cu (+0.12) vs Zn (-0.38) -> gap 0.50 -> ~1.10 V; Li (-0.98) vs LCO (+0.82) -> gap 1.80 -> ~3.96 V.
    rx_gap * 2.2
}

/// Etching and refining rule (materials_spec.md):
/// Materials with strong opposite-sign Rx react proportionally to the Rx gap and temperature.
pub fn rx_reaction_rate(a: &MaterialProps, b: &MaterialProps, temp_k: f32) -> f32 {
    if a.rx_polarity * b.rx_polarity >= 0.0 {
        return 0.0;
    }
    let rx_gap = (a.rx_polarity - b.rx_polarity).abs();
    if rx_gap < 0.20 {
        return 0.0;
    }
    // Fluids/acids react even at room temperature; high-melting solids need thermal activation.
    let min_t_onset = if a.hardness_mohs == 0.0 || b.hardness_mohs == 0.0 {
        260.0
    } else {
        500.0
    };
    if temp_k < min_t_onset {
        return 0.0;
    }
    let thermal_factor = ((temp_k - min_t_onset) / 400.0).clamp(0.05, 8.0);
    rx_gap * thermal_factor
}

/// Diode rule (materials_spec.md):
/// Two solids with bandgap in [0.5, 3.6] eV and opposite-sign effective Rx form a one-way junction.
pub fn is_diode_junction(
    a: &MaterialProps,
    a_dopant_rx: f32,
    b: &MaterialProps,
    b_dopant_rx: f32,
) -> bool {
    let a_semi = a.hardness_mohs > 0.0 && (0.5..=3.6).contains(&a.bandgap_ev);
    let b_semi = b.hardness_mohs > 0.0 && (0.5..=3.6).contains(&b.bandgap_ev);
    if !a_semi || !b_semi {
        return false;
    }
    let eff_a = (a.rx_polarity + a_dopant_rx).clamp(-1.0, 1.0);
    let eff_b = (b.rx_polarity + b_dopant_rx).clamp(-1.0, 1.0);
    eff_a * eff_b < -0.01
}

/// Observer-only descriptive label built strictly from physical properties (PRD 8.2).
/// Never uses English material names or IDs.
pub fn describe_material_props(p: &MaterialProps) -> String {
    let phase = if p.hardness_mohs == 0.0 {
        if p.density_g_cm3 < 0.05 {
            "gas"
        } else {
            "fluid"
        }
    } else if p.log10_elec_cond_s_m > 4.0 && p.bandgap_ev == 0.0 {
        "metal"
    } else if (0.5..=3.6).contains(&p.bandgap_ev) && p.log10_elec_cond_s_m > -5.0 {
        "semiconducting solid"
    } else if p.combustion_mj_kg > 10.0 && p.density_g_cm3 < 1.6 {
        "combustible organic"
    } else if p.optical_clarity_0_1 > 0.7 {
        "clear glassy solid"
    } else {
        "mineral solid"
    };

    let mut traits = Vec::with_capacity(3);
    if p.hardness_mohs >= 6.0 {
        traits.push("hard");
    } else if p.hardness_mohs > 0.0 && p.hardness_mohs <= 1.5 {
        traits.push("soft");
    }
    if p.brittleness_0_1 >= 0.80 {
        traits.push("brittle");
    } else if p.hardness_mohs > 0.0 && p.brittleness_0_1 <= 0.20 {
        traits.push("malleable");
    }
    if p.magnetic_index_0_9 >= 5.0 {
        traits.push("strongly magnetic");
    } else if p.magnetic_index_0_9 >= 1.5 {
        traits.push("magnetic");
    }
    if p.bio_utility >= 0.6 {
        traits.push("edible");
    } else if p.bio_utility <= -0.6 {
        traits.push("toxic");
    }
    if traits.is_empty() {
        phase.to_string()
    } else {
        format!("{} {}", traits.join(" "), phase)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::MaterialTable;

    #[test]
    fn battery_rule_cu_zn_in_acid_or_brine() {
        let table = MaterialTable::builtin().expect("builtin table");
        let cu = &table.get(81).props;
        let zn = &table.get(94).props;
        let acid = &table.get(121).props; // H2SO4, log_elec 1.85
        let pure_water = &table.get(21).props; // log_elec -5.3

        let v_acid = battery_voltage_v(zn, cu, acid);
        assert!(v_acid > 1.0 && v_acid < 1.3, "expected ~1.1V, got {v_acid}");
        assert_eq!(battery_voltage_v(zn, cu, pure_water), 0.0);
    }

    #[test]
    fn diode_rule_n_and_p_silicon() {
        let table = MaterialTable::builtin().expect("builtin table");
        let n_si = &table.get(184).props;
        let p_si = &table.get(185).props;
        let i_si = &table.get(183).props;
        assert!(is_diode_junction(n_si, 0.0, p_si, 0.0));
        assert!(!is_diode_junction(n_si, 0.0, n_si, 0.0));
        // Intrinsic silicon with opposite dopant_rx shifts also forms a diode!
        assert!(is_diode_junction(i_si, -0.35, i_si, 0.35));
    }

    #[test]
    fn superconductor_rule_nbti() {
        let table = MaterialTable::builtin().expect("builtin table");
        let nbti = &table.get(120).props;
        assert_eq!(effective_electrical_cond(120, nbti, 4.2), 15.0);
        assert_eq!(effective_electrical_cond(120, nbti, 293.0), nbti.log10_elec_cond_s_m);
    }

    #[test]
    fn rx_refining_coke_reduces_iron_ore() {
        let table = MaterialTable::builtin().expect("builtin table");
        let coke = &table.get(58).props; // Rx = -0.62
        let hematite = &table.get(63).props; // Rx = +0.25
        assert_eq!(rx_reaction_rate(coke, hematite, 300.0), 0.0);
        assert!(rx_reaction_rate(coke, hematite, 1500.0) > 1.5);
    }
}
