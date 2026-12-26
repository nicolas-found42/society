use crate::PlantIndividual;
use crate::bands::{BandPlant, for_each_band};
use soc_core::WorldPos;
use soc_matter::{MaterialTable, chem};
use soc_world::{FineRegion, WorldPatch};

#[derive(Debug, Default)]
pub struct FaunaHabitat {
    /// Closed, intact perimeters, derived from grounded assemblies at each ecology step.
    pub pens: Vec<(WorldPos, f64)>,
    /// Signed north/south displacement of a grazing group leader in metres per day.
    pub migration_y_m: f64,
}

impl FaunaHabitat {
    pub fn constrain(&self, from: WorldPos, to: &mut WorldPos) {
        for &(center, radius) in &self.pens {
            if center.layer != from.layer || center.distance_2d_m(from) > radius {
                continue;
            }
            let distance = center.distance_2d_m(*to);
            if distance > radius {
                let scale = radius * 0.999 / distance;
                to.x_m = center.x_m + (to.x_m - center.x_m) * scale;
                to.y_m = center.y_m + (to.y_m - center.y_m) * scale;
            }
        }
    }
}

/// Yield one plant lost, as the mass change of each material pool (kg).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CropLoss {
    harvest_mat_id: u16,
    harvest_kg: f64,
    soil_organic_kg: f64,
    oxygen_kg: f64,
    carbon_dioxide_kg: f64,
    water_kg: f64,
}

impl CropLoss {
    /// The reaction to book, or `None` when the plant lost nothing.
    pub fn terms(&self) -> Option<[(u16, f64); 5]> {
        (self.harvest_mat_id != 0).then_some([
            (self.harvest_mat_id, self.harvest_kg),
            (chem::pool::SOIL_ORGANIC, self.soil_organic_kg),
            (chem::pool::OXYGEN, self.oxygen_kg),
            (chem::pool::CARBON_DIOXIDE, self.carbon_dioxide_kg),
            (chem::pool::WATER, self.water_kg),
        ])
    }
}

/// Yield lost to wet rot, inundation or dry ground returns to the patch's material pools.
/// Fills `losses` with one entry per plant.
pub(crate) fn crop_losses(
    plants: &mut [PlantIndividual],
    region: &mut FineRegion,
    days: f64,
    table: &MaterialTable,
    threads: usize,
    losses: &mut Vec<CropLoss>,
) {
    let drought = region.synoptic.anomalies.drought_intensity_0_1;
    let side = usize::from(region.size);
    // Blight spreads from last step's field, so plant iteration order cannot spread it farther.
    let last_blight: Vec<f32> = region.patches.iter().map(|p| p.ground.crop_blight).collect();
    for_each_band(plants, losses, region, threads, |plants, patches, first_patch| {
        let mut exposed = vec![false; patches.len()];
        for BandPlant { cell, plant, out } in plants {
            *out = CropLoss::default();
            if plant.generation == 0 || plant.harvest_kg <= 0.001 || !plant.genome.harvest_is_edible() {
                continue;
            }
            let patch = &mut patches[cell];
            if !exposed[cell] {
                exposed[cell] = true;
                let damp = (patch.air.humidity_0_1 - 0.65).max(0.0);
                if damp > 0.0 {
                    let (x, y) = ((first_patch + cell) % side, (first_patch + cell) / side);
                    let adjacent = [
                        (x.saturating_sub(1), y),
                        ((x + 1).min(side - 1), y),
                        (x, y.saturating_sub(1)),
                        (x, (y + 1).min(side - 1)),
                    ]
                    .into_iter()
                    .map(|(x, y)| last_blight[y * side + x])
                    .fold(0.0, f32::max);
                    let exposure = damp * ((patch.ground.soil_moisture_0_1 - 0.7).max(0.0) + adjacent);
                    patch.ground.crop_blight = 1.0 - (1.0 - patch.ground.crop_blight) * (-exposure * days as f32).exp();
                }
            }
            let rate = loss_rate(plant, patch, drought) + 0.1 * f64::from(patch.ground.crop_blight);
            if rate <= 0.0 {
                continue;
            }
            let kg = plant.harvest_kg * (1.0 - (-days * rate).exp());
            plant.harvest_kg -= kg;
            let d = patch.decompose(plant.harvest_mat_id, kg, table);
            *out = CropLoss {
                harvest_mat_id: plant.harvest_mat_id,
                harvest_kg: -(d.input_kg - d.left_kg),
                soil_organic_kg: d.to_soil_kg,
                oxygen_kg: -d.o2_kg,
                carbon_dioxide_kg: d.co2_kg,
                water_kg: d.h2o_kg,
            };
        }
    });
}

fn loss_rate(plant: &PlantIndividual, patch: &WorldPatch, drought: f32) -> f64 {
    let moist = patch.ground.soil_moisture_0_1;
    let wilt = drought * (0.4 - moist - 0.2 * plant.genome.drought_tolerance_0_1()).max(0.0);
    let flood = (patch.ground.flood_depth_m - 0.2).clamp(0.0, 1.0);
    let wet_rot = (moist - 0.7).max(0.0)
        * (patch.air.humidity_0_1 - 0.75).max(0.0)
        * ((patch.air.temp_k - 278.0) / 12.0).clamp(0.0, 1.0);
    f64::from(0.4 * wilt + 0.6 * flood + 2.0 * wet_rot)
}
