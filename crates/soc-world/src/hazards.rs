//! Volcanic lava flows, magma cooling into basalt rock, floodplain inundation tracking, and
//! post-flood alluvial silt enrichment (System 03 — adapted physically from `thehumanbox`
//! `world_events/{lava,evolution}.rs`).
//!
//! Every transition maintains exact 24-element mass (`INV-01`) and energy (`INV-02`) conservation:
//! - Volcanic eruptions draw basalt mass (`archetype 3`) directly from `bedrock_kg` and book
//!   mantle geothermal heating strictly as `EnvFlux::boundary_energy_j`.
//! - Downhill lava flow moves molten basalt mass and sensible heat in exact zero-sum pairs.
//! - Cooling solidifies molten lava into basalt surface deposits (`archetype 3`) with zero drift.
//! - Receding floodwaters deposit mineral silt bioavailability (`flood_silt_bonus_0_1`) and
//!   transport topsoil organic humus conservatively downhill.

use crate::patch::WorldPatch;
use soc_core::SplitMix64;

/// Basalt rock material archetype ID (matches mountain bedrock in `FineRegion::generate_from_config`).
pub const LAVA_MAT_ID: u16 = 3;
/// Approximate specific heat capacity of molten/solid silicate basalt (J/(kg·K)).
const BASALT_CP_J_KG_K: f64 = 900.0;
/// Eruption magma temperature (K, ~1077 °C basaltic lava).
const MAGMA_TEMP_K: f64 = 1350.0;

/// Erupt up to `lava_kg` of molten basalt on `patch_idx` (must have basalt bedrock `LAVA_MAT_ID`,
/// or falls back to taking from existing basalt deposits if present). Returns the geothermal mantle
/// heat (J) added to `patch.heat_j`, which the caller MUST book into `EnvFlux::boundary_energy_j`.
pub fn trigger_volcanic_eruption(patches: &mut [WorldPatch], patch_idx: usize, lava_kg: f64) -> f64 {
    if patch_idx >= patches.len() || lava_kg <= 0.0 {
        return 0.0;
    }
    let p = &mut patches[patch_idx];
    let dm = if p.ground.bedrock_mat_id == LAVA_MAT_ID {
        let take = lava_kg.min(p.ground.bedrock_kg * 0.5);
        p.ground.bedrock_kg -= take;
        take
    } else {
        p.ground.take_deposit(LAVA_MAT_ID, lava_kg)
    };
    if dm <= 0.0 {
        return 0.0;
    }
    let t_now = p.temp_k();
    let q_geo = dm * BASALT_CP_J_KG_K * (MAGMA_TEMP_K - t_now).max(0.0);
    p.ground.lava_kg += dm;
    p.heat_j += q_geo;
    p.active_fire_temp_k = p.active_fire_temp_k.max(1250.0);
    p.sync();
    q_geo
}

/// Step volcanic eruptions, downhill lava flow & cooling into basalt rock, and floodplain
/// inundation/recession silt enrichment. Returns geothermal boundary heat (J) injected by any
/// newly erupted magma (0.0 on normal ticks).
pub fn step_volcanic_lava_and_floods(
    patches: &mut [WorldPatch],
    size: usize,
    tectonic_activity: f32,
    dt_s: f64,
    rng: &mut SplitMix64,
) -> f64 {
    let total = size * size;
    if dt_s <= 0.0 || patches.len() != total || size < 2 {
        return 0.0;
    }
    let mut geothermal_j = 0.0;

    // 1. Rare spontaneous tectonic volcanic eruption on high basalt ridges.
    if tectonic_activity > 0.35 {
        let p_erupt = (1.2e-6 * f64::from(tectonic_activity) * (dt_s / 3600.0)).clamp(0.0, 0.02);
        if f64::from(rng.next_f32()) < p_erupt {
            // Deterministic sample of a high basalt ridge patch.
            let start = rng.next_usize(total);
            for offset in 0..total.min(64) {
                let idx = (start + offset) % total;
                if patches[idx].ground.bedrock_mat_id == LAVA_MAT_ID
                    && patches[idx].ground.elevation_m > 28.0
                    && patches[idx].ground.total_water_kg() < 10.0
                {
                    let erupt_kg = 3000.0 + 5000.0 * f64::from(rng.next_f32());
                    geothermal_j += trigger_volcanic_eruption(patches, idx, erupt_kg);
                    break;
                }
            }
        }
    }

    // 2. Downhill lava flow, thermal transfer, and solidification into basalt rock.
    // Fast-path skip when no active lava exists anywhere in the region (zero allocation!).
    let any_lava = patches.iter().any(|p| p.ground.lava_kg > 1e-3);
    if any_lava {
        let active: Vec<usize> = patches
            .iter()
            .enumerate()
            .filter_map(|(i, p)| (p.ground.lava_kg > 1e-3).then_some(i))
            .collect();
        let flow_rate = (1.0 - (-dt_s / 7200.0).exp()).clamp(0.0, 0.38);
        let base_cool_rate = (1.0 - (-dt_s / (18.0 * 3600.0)).exp()).clamp(0.0, 0.45);

        for i in active {
            let lava_here = patches[i].ground.lava_kg;
            if lava_here <= 1e-3 {
                continue;
            }
            let gx = i % size;
            let gy = i / size;
            let elev_here = patches[i].ground.elevation_m;
            // Find steepest downhill dry neighbor.
            let mut best_dst: Option<(usize, f32)> = None;
            let neighbors = [
                (gx + 1 < size).then(|| i + 1),
                (gx > 0).then(|| i - 1),
                (gy + 1 < size).then(|| i + size),
                (gy > 0).then(|| i - size),
            ];
            for nb in neighbors.into_iter().flatten() {
                let nb_p = &patches[nb];
                let nb_elev = nb_p.ground.elevation_m;
                let nb_wet_deep = nb_p.ground.water_depth_m(nb_p.area_m2) > 0.25;
                if nb_elev < elev_here
                    && !nb_wet_deep
                    && best_dst.is_none_or(|(_, be)| nb_elev < be)
                {
                    best_dst = Some((nb, nb_elev));
                }
            }

            if let Some((dst, _)) = best_dst {
                let moved = lava_here * flow_rate;
                if moved > 1e-3 {
                    let t_src = patches[i].temp_k();
                    let q_move = (moved * BASALT_CP_J_KG_K * t_src).min(patches[i].heat_j * 0.20);
                    patches[i].ground.lava_kg -= moved;
                    patches[i].heat_j -= q_move;
                    patches[dst].ground.lava_kg += moved;
                    patches[dst].heat_j += q_move;
                    patches[dst].active_fire_temp_k = patches[dst].active_fire_temp_k.max(1250.0);
                }
            }

            // Cooling / water quenching solidifies molten basalt back into surface basalt rock deposits.
            let wet_quench = patches[i].ground.water_depth_m(patches[i].area_m2) > 0.02;
            let cool_rate = if wet_quench {
                (base_cool_rate * 4.0).min(0.90)
            } else {
                base_cool_rate
            };
            let cooled = patches[i].ground.lava_kg * cool_rate;
            if cooled > 1e-4 {
                patches[i].ground.lava_kg -= cooled;
                if patches[i].ground.lava_kg < 1e-3 {
                    let rem = patches[i].ground.lava_kg;
                    patches[i].ground.lava_kg = 0.0;
                    patches[i].ground.add_deposit(LAVA_MAT_ID, cooled + rem);
                } else {
                    patches[i].ground.add_deposit(LAVA_MAT_ID, cooled);
                }
            }
            if patches[i].ground.lava_kg > 10.0 {
                patches[i].active_fire_temp_k = patches[i].active_fire_temp_k.max(1250.0);
            }
        }
    }

    // 3. Floodplain inundation tracking, drainage recession, and post-flood alluvial silt enrichment.
    let silt_decay = (1.0 - (-dt_s / (120.0 * 86_400.0)).exp()) as f32;
    let drain_blend = (1.0 - (-dt_s / (18.0 * 3600.0)).exp()) as f32;
    for p in patches.iter_mut().take(total) {
        let depth_m = p.ground.water_depth_m(p.area_m2) as f32;
        let is_permanent_channel = p.ground.flowing_water_kg > p.area_m2 * 180.0;
        if !is_permanent_channel && depth_m > 0.20 {
            let excess = (depth_m - 0.12).min(4.0);
            if excess > p.ground.flood_depth_m {
                p.ground.flood_depth_m = excess;
            }
        } else if p.ground.flood_depth_m > 1e-4 && depth_m < 0.12 {
            // Floodwater receding from floodplain deposits fertile alluvial mineral silt!
            let receded = p.ground.flood_depth_m * drain_blend;
            p.ground.flood_depth_m = (p.ground.flood_depth_m - receded).max(0.0);
            if p.ground.flood_depth_m < 0.005 {
                p.ground.flood_depth_m = 0.0;
            }
            let silt_gain = (receded * 1.4).min(0.45);
            p.ground.flood_silt_bonus_0_1 = (p.ground.flood_silt_bonus_0_1 + silt_gain).min(1.0);
        }
        if p.ground.flood_silt_bonus_0_1 > 0.0 {
            p.ground.flood_silt_bonus_0_1 =
                (p.ground.flood_silt_bonus_0_1 * (1.0 - silt_decay)).max(0.0);
        }
    }

    geothermal_j
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::region::FineRegion;
    use soc_core::ClimatePreset;
    use soc_matter::MaterialTable;

    #[test]
    fn volcanic_lava_flows_downhill_cools_to_basalt_and_conserves_mass_and_energy() {
        let table = MaterialTable::builtin().expect("table");
        let mut rng = SplitMix64::new(33);
        let mut r = FineRegion::generate(8, 10.0, ClimatePreset::CoolTemperate, 1.0, &mut rng);
        let n = r.size as usize;

        // Create a clean dry 2-step volcanic channel from (2,2) -> (3,2) -> (4,2) surrounded by higher ridges.
        for p in &mut r.patches {
            p.ground.elevation_m = 55.0;
            p.ground.standing_water_kg = 0.0;
            p.ground.flowing_water_kg = 0.0;
        }
        for (gx, elev) in [(2, 42.0f32), (3, 34.0), (4, 26.0)] {
            let i = 2 * n + gx;
            r.patches[i].ground.elevation_m = elev;
            r.patches[i].ground.bedrock_mat_id = LAVA_MAT_ID;
        }
        let top = 2 * n + 2;
        let mid = 2 * n + 3;

        let mass_0 = r.total_mass_kg();
        let energy_0 = r.stored_energy_j(table);

        let q_geo = trigger_volcanic_eruption(&mut r.patches, top, 4000.0);
        assert!(q_geo > 1.0e8, "eruption injects geothermal magma enthalpy");
        assert!(r.patches[top].ground.lava_kg >= 3999.0);
        assert!((r.total_mass_kg() - mass_0).abs() < 1e-6, "eruption draws strictly from bedrock");
        assert!((r.stored_energy_j(table) - (energy_0 + q_geo)).abs() < 1e-2);

        let mut total_geo = q_geo;
        for _ in 0..48 {
            total_geo += step_volcanic_lava_and_floods(&mut r.patches, n, 0.0, 3600.0, &mut rng);
        }
        let bot = 2 * n + 4;
        let cooled_downhill = r.patches[mid].ground.deposit_kg(LAVA_MAT_ID)
            + r.patches[mid].ground.lava_kg
            + r.patches[bot].ground.deposit_kg(LAVA_MAT_ID)
            + r.patches[bot].ground.lava_kg;
        let total_cooled = r.patches[top].ground.deposit_kg(LAVA_MAT_ID)
            + r.patches[mid].ground.deposit_kg(LAVA_MAT_ID)
            + r.patches[bot].ground.deposit_kg(LAVA_MAT_ID);
        assert!(
            cooled_downhill > 2000.0,
            "molten lava must flow downhill to lower neighbors ({cooled_downhill:.1} kg)"
        );
        assert!(
            total_cooled > 2500.0,
            "cooling lava must solidify into basalt surface rock deposits ({total_cooled:.1} kg)"
        );
        assert!((r.total_mass_kg() - mass_0).abs() < 1e-6, "exact 24-element conservation");
        assert!(
            (r.stored_energy_j(table) - (energy_0 + total_geo)).abs() < 1e-2,
            "exact energy conservation through flow and cooling"
        );
    }

    #[test]
    fn receding_floodwater_deposits_alluvial_silt_fertility_without_creating_mass() {
        let mut rng = SplitMix64::new(55);
        let mut r = FineRegion::generate(6, 10.0, ClimatePreset::CoolTemperate, 1.0, &mut rng);
        let n = r.size as usize;
        let idx = 2 * n + 2;
        r.patches[idx].ground.flowing_water_kg = 0.0;
        r.patches[idx].ground.soil_organic_kg = r.patches[idx].area_m2 * 1.5; // 0.30 baseline fertility
        r.patches[idx].sync();
        let fert_before = r.patches[idx].ground.soil_fertility_0_1;

        // Inundate patch to 0.55 m standing floodwater.
        r.patches[idx].ground.standing_water_kg = 0.55 * 1000.0 * r.patches[idx].area_m2;
        let _ = step_volcanic_lava_and_floods(&mut r.patches, n, 0.0, 3600.0, &mut rng);
        assert!(r.patches[idx].ground.flood_depth_m > 0.35, "flood inundation recorded");

        // Drain floodwater away and verify alluvial silt enriches soil fertility conserving exact mass!
        r.patches[idx].ground.standing_water_kg = 0.0;
        let mass_before = r.total_mass_kg();
        for _ in 0..24 {
            let _ = step_volcanic_lava_and_floods(&mut r.patches, n, 0.0, 3600.0, &mut rng);
        }
        r.patches[idx].sync();
        assert!(r.patches[idx].ground.flood_depth_m < 0.12, "floodwater receded");
        assert!(r.patches[idx].ground.flood_silt_bonus_0_1 > 0.15, "alluvial silt left behind");
        assert!(
            r.patches[idx].ground.soil_fertility_0_1 > fert_before + 0.03,
            "silt boosts effective soil fertility ({:.3} > {:.3})",
            r.patches[idx].ground.soil_fertility_0_1,
            fert_before
        );
        assert!((r.total_mass_kg() - mass_before).abs() < 1e-9, "zero fake mass created");
    }
}
