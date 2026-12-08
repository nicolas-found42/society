use crate::{EcoFlux, PlantIndividual};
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

/// Yield lost to wet rot, inundation or dry ground returns to the patch's material pools.
pub(crate) fn crop_losses(
    plants: &mut [PlantIndividual],
    region: &mut FineRegion,
    days: f64,
    table: &MaterialTable,
    flux: &mut EcoFlux,
) {
    let drought = region.synoptic.anomalies.drought_intensity_0_1;
    let mut affected = std::collections::BTreeMap::<usize, f32>::new();
    let side = usize::from(region.size);
    for plant in plants {
        if plant.generation == 0 || plant.harvest_kg <= 0.001 || !plant.genome.harvest_is_edible() {
            continue;
        }
        let pi = region.patch_index_at_pos(plant.pos.x_m, plant.pos.y_m);
        // Read last step's field before applying any new damage. Plant iteration order cannot spread blight farther.
        let field = affected.entry(pi).or_insert_with(|| {
            let p = &region.patches[pi];
            let damp = (p.air.humidity_0_1 - 0.65).max(0.0);
            if damp == 0.0 {
                return p.ground.crop_blight;
            }
            let x = pi % side;
            let y = pi / side;
            let adjacent = [
                (x.saturating_sub(1), y),
                ((x + 1).min(side - 1), y),
                (x, y.saturating_sub(1)),
                (x, (y + 1).min(side - 1)),
            ]
            .into_iter()
            .map(|(x, y)| region.patches[y * side + x].ground.crop_blight)
            .fold(0.0, f32::max);
            let exposure = damp * ((p.ground.soil_moisture_0_1 - 0.7).max(0.0) + adjacent);
            1.0 - (1.0 - p.ground.crop_blight) * (-exposure * days as f32).exp()
        });
        let patch = &mut region.patches[pi];
        let rate = loss_rate(plant, patch, drought) + 0.1 * f64::from(*field);
        if rate <= 0.0 {
            continue;
        }
        let kg = plant.harvest_kg * (1.0 - (-days * rate).exp());
        plant.harvest_kg -= kg;
        let d = patch.decompose(plant.harvest_mat_id, kg, table);
        flux.reactions.push(vec![
            (plant.harvest_mat_id, -(d.input_kg - d.left_kg)),
            (chem::pool::SOIL_ORGANIC, d.to_soil_kg),
            (chem::pool::OXYGEN, -d.o2_kg),
            (chem::pool::CARBON_DIOXIDE, d.co2_kg),
            (chem::pool::WATER, d.h2o_kg),
        ]);
    }
    for (pi, blight) in affected {
        region.patches[pi].ground.crop_blight = blight;
    }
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
