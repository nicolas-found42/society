use th_materials::MaterialTable;
use th_objects::PhysicalPart;

/// Subsystem E: One unified condition and decay law for all matter (PRD 5.3).
/// Meat rotting, grain moulding, wood decaying, iron rusting, clay drying, and cooking all come from this.
#[allow(clippy::too_many_arguments)]
pub fn update_part_condition(
    part: &mut PhysicalPart,
    ambient_temp_k: f32,
    ambient_humidity: f32,
    o2_fraction: f32,
    in_enclosure: bool,
    dt_s: f32,
    decay_rate_scale: f32,
    table: &MaterialTable,
) {
    if dt_s <= 0.0 {
        return;
    }
    let dt_days = dt_s / 86_400.0;
    let primary = table.get(part.mix.primary_id());
    let rates = &primary.condition_rates;
    let props = &primary.props;

    // 1. Thermal relaxation toward ambient temperature (slower inside an insulated enclosure).
    let tau_s = (600.0 / props.thermal_cond_w_mk.clamp(0.02, 50.0)).clamp(30.0, 3600.0)
        * if in_enclosure { 2.5 } else { 1.0 };
    let alpha_t = (dt_s / tau_s).clamp(0.0, 0.5);
    part.temp_k = (part.temp_k + alpha_t * (ambient_temp_k - part.temp_k)).max(2.7);

    // 2. Moisture equilibrium with ambient humidity (and drying when heated above 330 K).
    let target_moisture = if part.temp_k > 350.0 {
        0.0
    } else if in_enclosure {
        (ambient_humidity * 0.65).clamp(0.02, 1.0)
    } else {
        ambient_humidity.clamp(0.02, 1.0)
    };
    let dry_boost = if part.temp_k > 340.0 { 6.0 } else { 1.0 };
    let dm = (target_moisture - part.moisture)
        * (rates.hygroscopic_rate_per_day * dry_boost * dt_days).clamp(0.0, 0.5);
    part.moisture = (part.moisture + dm).clamp(0.0, 1.0);

    // 3. Temperature history & thermal chemical transformation (cooking, firing, charring).
    if part.temp_k >= rates.thermal_change_onset_k {
        let excess = (part.temp_k - rates.thermal_change_onset_k) / 100.0;
        let d_hist = (rates.thermal_change_rate_per_s * (1.0 + excess) * dt_s).clamp(0.0, 0.5);
        part.temp_history += d_hist;
        part.chem_change = (part.chem_change + d_hist).clamp(0.0, 1.0);
        // High heat sterilizes microbes (boiling >= 373 K or cooking >= 345 K).
        if part.temp_k >= 345.0 {
            let kill = (dt_s * 0.02 * ((part.temp_k - 340.0) / 30.0).clamp(0.2, 5.0)).clamp(0.0, 0.99);
            part.microbe_load *= 1.0 - kill;
        }
    }

    // 4. Microbial growth / biological decay (peaks around 295–315 K and high moisture; halts when frozen or dry).
    if rates.decay_rate_per_day > 0.0 && part.temp_k > 274.0 && part.temp_k < 340.0 {
        let temp_opt = (1.0 - ((part.temp_k - 305.0).abs() / 35.0)).clamp(0.05, 1.0);
        let moist_factor = (part.moisture * 1.4).clamp(0.02, 1.0);
        let enclosure_shield = if in_enclosure { 0.45 } else { 1.0 };
        let growth = rates.decay_rate_per_day
            * temp_opt
            * moist_factor
            * enclosure_shield
            * decay_rate_scale
            * dt_days;
        part.microbe_load = (part.microbe_load + growth).clamp(0.0, 3.0);
        part.chem_change = (part.chem_change + growth * 0.5).clamp(0.0, 1.0);
    }

    // 5. Chemical corrosion / oxidation (iron rusting in moist oxygen).
    if rates.corrosion_rate_per_day > 0.0 {
        let corr = rates.corrosion_rate_per_day
            * part.moisture
            * o2_fraction.clamp(0.0, 1.0)
            * decay_rate_scale
            * dt_days;
        part.chem_change = (part.chem_change + corr).clamp(0.0, 1.0);
        part.fatigue_damage = (part.fatigue_damage + corr * 0.25).clamp(0.0, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use th_core::PartId;
    use th_materials::MaterialMix;
    use th_objects::PartGeometry;

    #[test]
    fn dry_cool_enclosure_keeps_grain_far_longer_than_warm_wet_outdoors() {
        let table = MaterialTable::builtin().unwrap();
        let geom = PartGeometry::from_box_and_edge(0.1, 0.1, 0.05, 1.0, 5000.0, 1.0);
        let mut stored = PhysicalPart::new(PartId(1), MaterialMix::pure(33), geom, 1.0, 280.0);
        let mut exposed = PhysicalPart::new(PartId(2), MaterialMix::pure(33), geom, 1.0, 303.0);
        stored.moisture = 0.08;
        exposed.moisture = 0.85;

        for _ in 0..30 {
            update_part_condition(&mut stored, 280.0, 0.25, 0.21, true, 86_400.0, 1.0, table);
            update_part_condition(&mut exposed, 303.0, 0.85, 0.21, false, 86_400.0, 1.0, table);
        }

        assert!(stored.microbe_load < exposed.microbe_load * 0.35);
        assert!(stored.effective_props(table).bio_utility > exposed.effective_props(table).bio_utility);
    }

    #[test]
    fn heating_meat_sterilizes_and_cooks_it() {
        let table = MaterialTable::builtin().unwrap();
        let geom = PartGeometry::from_box_and_edge(0.1, 0.1, 0.04, 0.5, 5000.0, 1.0);
        let mut meat = PhysicalPart::new(PartId(1), MaterialMix::pure(31), geom, 0.5, 380.0);
        meat.microbe_load = 0.4;
        let raw_bio = meat.effective_props(table).bio_utility;

        for _ in 0..20 {
            update_part_condition(&mut meat, 400.0, 0.2, 0.21, false, 30.0, 1.0, table);
        }
        assert!(meat.microbe_load < 0.05);
        assert!(meat.effective_props(table).bio_utility > raw_bio);
    }
}
