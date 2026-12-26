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

/// Step volcanic eruptions and downhill lava flow & cooling into basalt rock. `has_lava` says whether
/// any patch holds more than 1 g of lava already. Returns geothermal boundary heat (J) injected by any
/// newly erupted magma (0.0 on normal ticks).
pub(crate) fn step_volcanic_lava(
    patches: &mut [WorldPatch],
    size: usize,
    tectonic_activity: f32,
    mut has_lava: bool,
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
                    let previous = patches[idx].ground.lava_kg;
                    geothermal_j += trigger_volcanic_eruption(patches, idx, erupt_kg);
                    let erupted = patches[idx].ground.lava_kg - previous;
                    if erupted > 0.0 {
                        has_lava = true;
                        let ash = (erupted / 8000.0).min(1.0) as f32;
                        lay_toxic_fallout(patches, size, idx % size, idx / size, 1.0 + 2.0 * ash, ash);
                    }
                    break;
                }
            }
        }
    }

    // 2. Downhill lava flow, thermal transfer, and solidification into basalt rock.
    // Fast-path skip when no active lava exists anywhere in the region (zero allocation!).
    if has_lava {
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

    geothermal_j
}

/// Deposit a radial disc of lingering toxic fallout/ash contamination over patches around `(cx, cy)`.
pub fn lay_toxic_fallout(
    patches: &mut [WorldPatch],
    size: usize,
    cx: usize,
    cy: usize,
    radius_cells: f32,
    strength_0_1: f32,
) {
    let total = size * size;
    if patches.len() != total || radius_cells <= 0.0 || strength_0_1 <= 0.0 {
        return;
    }
    let s = strength_0_1.clamp(0.0, 1.0);
    let r = radius_cells.ceil() as isize;
    let r2 = radius_cells * radius_cells;
    for dy in -r..=r {
        let ny = cy as isize + dy;
        if ny < 0 || ny >= size as isize {
            continue;
        }
        for dx in -r..=r {
            let nx = cx as isize + dx;
            if nx < 0 || nx >= size as isize {
                continue;
            }
            let d2 = (dx * dx + dy * dy) as f32;
            if d2 > r2 {
                continue;
            }
            let falloff = 1.0 - 0.65 * (d2.sqrt() / radius_cells.max(1e-3));
            let idx = (ny as usize) * size + (nx as usize);
            patches[idx].ground.toxic_fallout_0_1 =
                (patches[idx].ground.toxic_fallout_0_1 + s * falloff).clamp(0.0, 1.0);
            patches[idx].sync();
        }
    }
}

/// Woodland canopy absorption: dense woody flora biomass actively scrubs airborne smog particulates
/// (adapted physically from `thehumanbox/civ/land/smog.rs`).
#[inline]
pub fn apply_canopy_smog_scrub(patch: &mut WorldPatch, woody_biomass_kg: f64, dt_s: f64) {
    if patch.air.smog_ppm <= 1e-3 || woody_biomass_kg <= 10.0 || dt_s <= 0.0 {
        return;
    }
    // Up to 70% scrubbing efficiency per 6h in dense mature forest (~1200 kg woody biomass/patch).
    let canopy_cov = (woody_biomass_kg / (patch.area_m2 * 12.0).max(100.0)).clamp(0.0, 1.0) as f32;
    let scrub = (0.70 * canopy_cov * (1.0 - (-dt_s / (6.0 * 3600.0)).exp()) as f32).clamp(0.0, 0.75);
    patch.air.smog_ppm = (patch.air.smog_ppm * (1.0 - scrub)).max(0.0);
}

/// Record localized soil exhaustion from intensive harvesting on a patch.
#[inline]
pub fn record_harvest_exhaustion(patch: &mut WorldPatch, harvested_kg: f64) {
    if harvested_kg <= 0.0 {
        return;
    }
    let delta = ((harvested_kg / (patch.area_m2 * 0.45).max(5.0)) as f32).clamp(0.0, 0.25);
    patch.ground.soil_exhaustion_0_1 = (patch.ground.soil_exhaustion_0_1 + delta).clamp(0.0, 1.0);
    let raw_fert = (patch.ground.soil_organic_kg / (patch.area_m2 * crate::patch::FERTILE_ORGANIC_KG_M2)
        + 0.25 * f64::from(patch.ground.flood_silt_bonus_0_1))
    .clamp(0.0, 1.0);
    let env_penalty = (1.0 - 0.50 * f64::from(patch.ground.soil_acidity_0_1))
        * (1.0 - 0.85 * f64::from(patch.ground.toxic_fallout_0_1))
        * (1.0 - 0.55 * f64::from(patch.ground.soil_exhaustion_0_1));
    patch.ground.soil_fertility_0_1 = (raw_fert * env_penalty).clamp(0.0, 1.0) as f32;
}

/// Record woodland canopy clearing scar when trees/woody biomass are felled or burned on a patch.
#[inline]
pub fn record_canopy_clearing(patch: &mut WorldPatch, felled_wood_kg: f64) {
    if felled_wood_kg <= 0.0 {
        return;
    }
    let delta = ((felled_wood_kg / (patch.area_m2 * 2.5).max(20.0)) as f32).clamp(0.0, 0.60);
    patch.ground.deforestation_0_1 = (patch.ground.deforestation_0_1 + delta).clamp(0.0, 1.0);
}

/// Per-step rates for what a patch's own ground and air remember: floods, smog, acid soil, toxic
/// fallout, and fallow land. Each patch is stepped on its own, so rows can run on any thread.
pub(crate) struct LandStep {
    dt_hours: f32,
    dt_days: f32,
    silt_decay: f32,
    drain_blend: f32,
    smog_build: f32,
    acid_recover: f32,
    fallout_decay_base: f32,
    base_fallow: f32,
    base_regrow: f32,
}

impl LandStep {
    pub(crate) fn new(dt_s: f64) -> Self {
        let dt_hours = (dt_s / 3600.0) as f32;
        let dt_days = (dt_s / 86_400.0) as f32;
        Self {
            dt_hours,
            dt_days,
            silt_decay: (1.0 - (-dt_s / (120.0 * 86_400.0)).exp()) as f32,
            drain_blend: (1.0 - (-dt_s / (18.0 * 3600.0)).exp()) as f32,
            smog_build: (1.0 - (-dt_hours / 3.0).exp()).clamp(0.0, 0.8),
            acid_recover: (1.0 - (-dt_days / 90.0).exp()).clamp(0.0, 0.5),
            fallout_decay_base: (1.0 - (-dt_days / 110.0).exp()).clamp(0.0, 0.5),
            base_fallow: (1.0 - (-dt_days / 45.0).exp()).clamp(0.0, 0.5),
            base_regrow: (1.0 - (-dt_days / 65.0).exp()).clamp(0.0, 0.5),
        }
    }

    pub(crate) fn update_patch(&self, p: &mut WorldPatch) {
        self.step_flood(p);
        self.step_smog_and_fallout(p);
        self.step_land_memory(p);
    }

    /// Floodplain inundation tracking, drainage recession, and post-flood alluvial silt enrichment.
    fn step_flood(&self, p: &mut WorldPatch) {
        if p.ground.flood_depth_m == 0.0
            && p.ground.flood_silt_bonus_0_1 == 0.0
            && p.ground.standing_water_kg + p.ground.flowing_water_kg <= p.area_m2 * 200.0
        {
            return;
        }
        let depth_m = p.ground.water_depth_m(p.area_m2) as f32;
        let is_permanent_channel = p.ground.flowing_water_kg > p.area_m2 * 180.0;
        if !is_permanent_channel && depth_m > 0.20 {
            let excess = (depth_m - 0.12).min(4.0);
            if excess > p.ground.flood_depth_m {
                p.ground.flood_depth_m = excess;
            }
        } else if p.ground.flood_depth_m > 1e-4 && depth_m < 0.12 {
            // Floodwater receding from floodplain deposits fertile alluvial mineral silt!
            let receded = p.ground.flood_depth_m * self.drain_blend;
            p.ground.flood_depth_m = (p.ground.flood_depth_m - receded).max(0.0);
            if p.ground.flood_depth_m < 0.005 {
                p.ground.flood_depth_m = 0.0;
            }
            let silt_gain = (receded * 1.4).min(0.45);
            p.ground.flood_silt_bonus_0_1 = (p.ground.flood_silt_bonus_0_1 + silt_gain).min(1.0);
        }
        if p.ground.flood_silt_bonus_0_1 > 0.0 {
            p.ground.flood_silt_bonus_0_1 =
                (p.ground.flood_silt_bonus_0_1 * (1.0 - self.silt_decay)).max(0.0);
        }
    }

    /// Evolve atmospheric smog, acid-rain/smog soil acidification, and toxic fallout settling.
    /// Purely modifies trace pollutant/pH indices without creating or destroying conserved bulk mass.
    fn step_smog_and_fallout(&self, p: &mut WorldPatch) {
        if p.air.smoke_kg <= 1e-6
            && p.ground.lava_kg <= 10.0
            && p.air.smog_ppm == 0.0
            && p.ground.soil_acidity_0_1 == 0.0
            && p.ground.toxic_fallout_0_1 == 0.0
        {
            return;
        }
        // 1. Smog accumulation from dense combustion smoke (`smoke_kg`) and active volcanic lava degassing.
        let air_kg = p.air.gas_kg().max(1.0);
        let smoke_ppm_source = ((p.air.smoke_kg / air_kg) * 1.0e6) as f32;
        let lava_ppm_source = if p.ground.lava_kg > 10.0 {
            ((p.ground.lava_kg / 500.0).min(1.0) as f32) * 320.0
        } else {
            0.0
        };
        let target_source = smoke_ppm_source * 0.8 + lava_ppm_source;
        if target_source > 1.0 {
            p.air.smog_ppm = (p.air.smog_ppm + target_source * self.smog_build).min(2000.0);
        }

        // 2. Wind dispersion and wet precipitation washout (acid rain transfers smog acidity to topsoil!).
        if p.air.smog_ppm > 1e-4 {
            let wind = p.air.wind_speed_m_s();
            let precip = p.air.rain_mm_hr + p.air.snow_mm_hr;
            let disp_rate = (0.04 + 0.06 * wind) * self.dt_hours;
            let wash_rate = (0.18 * precip) * self.dt_hours;
            let total_clear = (1.0 - (-(disp_rate + wash_rate)).exp()).clamp(0.0, 0.95);
            let washed_ppm = if disp_rate + wash_rate > 1e-6 {
                p.air.smog_ppm * total_clear * (wash_rate / (disp_rate + wash_rate))
            } else {
                0.0
            };
            // Heavy dry smog (> 50 ppm) or wet acid-rain washout acidifies topsoil.
            let dry_acid = ((p.air.smog_ppm - 50.0).max(0.0) / 1000.0) * 0.012 * self.dt_days;
            let wet_acid = (washed_ppm / 400.0) * 0.08;
            if dry_acid + wet_acid > 0.0 {
                p.ground.soil_acidity_0_1 = (p.ground.soil_acidity_0_1 + dry_acid + wet_acid).clamp(0.0, 1.0);
            }
            p.air.smog_ppm = (p.air.smog_ppm * (1.0 - total_clear)).max(0.0);
            if p.air.smog_ppm < 1e-3 {
                p.air.smog_ppm = 0.0;
            }
        } else if p.ground.soil_acidity_0_1 > 0.0 {
            // Natural mineral weathering & carbonate buffering slowly neutralize acid soil.
            p.ground.soil_acidity_0_1 = (p.ground.soil_acidity_0_1 * (1.0 - self.acid_recover)).max(0.0);
            if p.ground.soil_acidity_0_1 < 1e-4 {
                p.ground.soil_acidity_0_1 = 0.0;
            }
        }

        // 3. Toxic fallout settling & weathering decay (faster with rain runoff).
        if p.ground.toxic_fallout_0_1 > 0.0 {
            let rain_boost = 1.0 + 0.4 * p.air.rain_mm_hr.min(3.0);
            let decay = (self.fallout_decay_base * rain_boost).clamp(0.0, 0.65);
            p.ground.toxic_fallout_0_1 = (p.ground.toxic_fallout_0_1 * (1.0 - decay)).max(0.0);
            if p.ground.toxic_fallout_0_1 < 1e-4 {
                p.ground.toxic_fallout_0_1 = 0.0;
            }
        }
    }

    /// Advance fallow soil recovery and woodland canopy regrowth memory.
    /// Moist organic fallow soils restore fertility cleanly; cleared woodland slowly recovers
    /// pioneer canopy readiness when moisture is adequate and toxic contamination is absent.
    fn step_land_memory(&self, p: &mut WorldPatch) {
        if p.ground.crop_blight > 0.0 {
            p.ground.crop_blight *= 1.0 - self.base_fallow;
            if p.ground.crop_blight < 1e-4 { p.ground.crop_blight = 0.0; }
        }
        if p.ground.path_wear > 0.0 {
            p.ground.path_wear *= 1.0 - self.base_regrow;
            if p.ground.path_wear < 1e-5 { p.ground.path_wear = 0.0; }
        }
        if p.ground.soil_exhaustion_0_1 == 0.0 && p.ground.deforestation_0_1 == 0.0 {
            return;
        }
        if p.ground.soil_exhaustion_0_1 > 0.0 {
            let moist_factor = (0.25 + 1.25 * p.ground.soil_moisture_0_1).clamp(0.15, 1.5);
            let organic_factor = ((p.ground.soil_organic_kg / (p.area_m2 * 2.5).max(1.0)) as f32).clamp(0.3, 1.4);
            let rec = (self.base_fallow * moist_factor * organic_factor).clamp(0.0, 0.65);
            p.ground.soil_exhaustion_0_1 = (p.ground.soil_exhaustion_0_1 * (1.0 - rec)).max(0.0);
            if p.ground.soil_exhaustion_0_1 < 1e-4 {
                p.ground.soil_exhaustion_0_1 = 0.0;
            }
        }
        if p.ground.deforestation_0_1 > 0.0
            && p.ground.soil_moisture_0_1 > 0.20
            && p.ground.toxic_fallout_0_1 < 0.25
        {
            let moist_factor = (p.ground.soil_moisture_0_1 * 1.4).clamp(0.25, 1.3);
            let rec = (self.base_regrow * moist_factor).clamp(0.0, 0.50);
            p.ground.deforestation_0_1 = (p.ground.deforestation_0_1 * (1.0 - rec)).max(0.0);
            if p.ground.deforestation_0_1 < 1e-4 {
                p.ground.deforestation_0_1 = 0.0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::region::FineRegion;
    use soc_core::ClimatePreset;
    use soc_matter::MaterialTable;

    fn each_patch(patches: &mut [WorldPatch], dt_s: f64, step: fn(&LandStep, &mut WorldPatch)) {
        let land = LandStep::new(dt_s);
        patches.iter_mut().for_each(|p| step(&land, p));
    }

    fn step_lava_and_floods(patches: &mut [WorldPatch], size: usize, tectonic: f32, dt_s: f64, rng: &mut SplitMix64) -> f64 {
        let has_lava = patches.iter().any(|p| p.ground.lava_kg > 1e-3);
        let geothermal_j = step_volcanic_lava(patches, size, tectonic, has_lava, dt_s, rng);
        each_patch(patches, dt_s, LandStep::step_flood);
        geothermal_j
    }

    #[test]
    fn a_spontaneous_eruption_deposits_ash_beyond_the_vent() {
        let mut rng = SplitMix64::new(17);
        let mut r = FineRegion::generate(8, 10.0, ClimatePreset::CoolTemperate, 1.0, &mut rng);
        for p in &mut r.patches {
            p.ground.bedrock_mat_id = LAVA_MAT_ID;
            p.ground.elevation_m = 30.0;
        }
        // Pick a weather draw within the event band so this runs the normal trigger deterministically.
        let mut event_rng = (1..10000).map(SplitMix64::new).find(|r| { let mut probe = *r; probe.next_f32() < 0.015 }).unwrap();
        let heat = step_lava_and_floods(&mut r.patches, 8, 1.0, 720.0 * 86400.0, &mut event_rng);
        assert!(heat > 0.0);
        assert!(r.patches.iter().filter(|p| p.ground.toxic_fallout_0_1 > 0.0).count() >= 3);
    }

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
            total_geo += step_lava_and_floods(&mut r.patches, n, 0.0, 3600.0, &mut rng);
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
        let _ = step_lava_and_floods(&mut r.patches, n, 0.0, 3600.0, &mut rng);
        assert!(r.patches[idx].ground.flood_depth_m > 0.35, "flood inundation recorded");

        // Drain floodwater away and verify alluvial silt enriches soil fertility conserving exact mass!
        r.patches[idx].ground.standing_water_kg = 0.0;
        let mass_before = r.total_mass_kg();
        for _ in 0..24 {
            let _ = step_lava_and_floods(&mut r.patches, n, 0.0, 3600.0, &mut rng);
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

    #[test]
    fn smog_acidifies_soil_canopy_scrubs_it_and_fallout_decays() {
        let mut rng = SplitMix64::new(88);
        let mut r = FineRegion::generate(8, 10.0, ClimatePreset::CoolTemperate, 1.0, &mut rng);
        let n = r.size as usize;
        let bare = 2 * n + 2;
        let wooded = 2 * n + 5;

        r.patches[bare].ground.soil_organic_kg = r.patches[bare].area_m2 * 4.0;
        r.patches[bare].sync();
        let fert_clean = r.patches[bare].ground.soil_fertility_0_1;

        // Dense industrial smoke + rain washout -> smog buildup & soil acidification.
        r.patches[bare].air.smoke_kg = 4.0;
        r.patches[wooded].air.smoke_kg = 4.0;
        r.patches[bare].air.rain_mm_hr = 1.5;
        r.patches[wooded].air.rain_mm_hr = 0.0;
        for _ in 0..8 {
            each_patch(&mut r.patches, 3600.0, LandStep::step_smog_and_fallout);
            apply_canopy_smog_scrub(&mut r.patches[wooded], 1500.0, 3600.0);
        }
        r.patches[bare].sync();
        assert!(
            r.patches[bare].ground.soil_acidity_0_1 > 0.05,
            "acid rain from dense smoke must acidify soil ({})",
            r.patches[bare].ground.soil_acidity_0_1
        );
        assert!(
            r.patches[bare].ground.soil_fertility_0_1 < fert_clean,
            "soil acidification must reduce effective fertility"
        );
        // Compare bare vs wooded under identical dry smoke load.
        r.patches[bare].air.rain_mm_hr = 0.0;
        r.patches[bare].air.smog_ppm = 200.0;
        r.patches[wooded].air.smog_ppm = 200.0;
        apply_canopy_smog_scrub(&mut r.patches[wooded], 1500.0, 3600.0);
        assert!(
            r.patches[wooded].air.smog_ppm < r.patches[bare].air.smog_ppm * 0.92,
            "woodland canopy must scrub airborne smog"
        );

        // Toxic fallout disc suppresses fertility and decays over seasons.
        let f_idx = 5 * n + 5;
        r.patches[f_idx].ground.soil_organic_kg = r.patches[f_idx].area_m2 * 4.0;
        r.patches[f_idx].sync();
        let fert_pre_fallout = r.patches[f_idx].ground.soil_fertility_0_1;
        lay_toxic_fallout(&mut r.patches, n, 5, 5, 2.0, 0.9);
        assert!(r.patches[f_idx].ground.toxic_fallout_0_1 >= 0.89);
        assert!(r.patches[f_idx].ground.soil_fertility_0_1 < fert_pre_fallout * 0.35);
        for _ in 0..240 {
            each_patch(&mut r.patches, 86_400.0, LandStep::step_smog_and_fallout);
        }
        assert!(
            r.patches[f_idx].ground.toxic_fallout_0_1 < 0.15,
            "toxic fallout must weather away over multi-season timescales"
        );
    }

    #[test]
    fn land_memory_exhausts_soil_on_heavy_harvest_and_recovers_when_fallow() {
        let mut rng = SplitMix64::new(101);
        let mut r = FineRegion::generate(6, 10.0, ClimatePreset::CoolTemperate, 1.0, &mut rng);
        let n = r.size as usize;
        let idx = 2 * n + 2;
        r.patches[idx].ground.soil_organic_kg = r.patches[idx].area_m2 * 4.5;
        r.patches[idx].ground.soil_water_kg = r.patches[idx].area_m2 * 22.0;
        r.patches[idx].sync();
        let fert_init = r.patches[idx].ground.soil_fertility_0_1;

        for _ in 0..8 {
            record_harvest_exhaustion(&mut r.patches[idx], 8.0);
        }
        assert!(r.patches[idx].ground.soil_exhaustion_0_1 > 0.5);
        assert!(
            r.patches[idx].ground.soil_fertility_0_1 < fert_init * 0.78,
            "soil exhaustion must depress effective fertility"
        );
        record_canopy_clearing(&mut r.patches[idx], 180.0);
        assert!(r.patches[idx].ground.deforestation_0_1 > 0.4);

        for _ in 0..90 {
            each_patch(&mut r.patches, 86_400.0, LandStep::step_land_memory);
        }
        r.patches[idx].sync();
        assert!(
            r.patches[idx].ground.soil_exhaustion_0_1 < 0.15,
            "moist fallow soil must recover from exhaustion"
        );
        assert!(
            r.patches[idx].ground.deforestation_0_1 < 0.25,
            "cleared woodland must recover canopy readiness when left undisturbed"
        );
        assert!(r.patches[idx].ground.soil_fertility_0_1 > fert_init * 0.85);
    }
}
