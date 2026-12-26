//! Plants stepped with the ground they stand on, one band of patch rows per task.
use crate::PlantIndividual;
use rayon::prelude::*;
use soc_world::{FineRegion, WorldPatch};

/// Plants at which stepping them is split across threads.
const PARALLEL_PLANTS_CROSSOVER: usize = 512;

/// One plant, the slot for what happened to it, and the index of its patch within its band.
pub(crate) struct BandPlant<'a, T> {
    pub cell: usize,
    pub plant: &'a mut PlantIndividual,
    pub out: &'a mut T,
}

/// Call `step(plants, patches, first_patch)` for every band of patch rows.
///
/// Plants on one patch compete for its water and gases, so each patch belongs to one band and every
/// band keeps plant order. Bands never share a patch, so the result is the same on any number of
/// threads. Random draws and ledger sums depend on order across bands: do them afterwards from `outs`.
pub(crate) fn for_each_band<T: Default + Send>(
    plants: &mut [PlantIndividual],
    outs: &mut Vec<T>,
    region: &mut FineRegion,
    threads: usize,
    step: impl Fn(&mut dyn Iterator<Item = BandPlant<T>>, &mut [WorldPatch], usize) + Sync,
) {
    outs.resize_with(plants.len(), T::default);
    let rows = usize::from(region.size);
    let cells: Vec<usize> = plants.iter().map(|p| region.patch_index_at_pos(p.pos.x_m, p.pos.y_m)).collect();
    let all = plants.iter_mut().zip(outs).zip(cells).map(|((plant, out), cell)| BandPlant { cell, plant, out });
    if threads <= 1 || all.len() < PARALLEL_PLANTS_CROSSOVER {
        step(&mut { all }, &mut region.patches, 0);
        return;
    }
    let bands = (rayon::current_num_threads() * 2).min(rows);
    let band_cells = rows.div_ceil(bands) * rows;
    let mut banded: Vec<Vec<BandPlant<T>>> = Vec::new();
    banded.resize_with(region.patches.len().div_ceil(band_cells), || Vec::with_capacity(all.len() / bands * 2));
    for p in all {
        banded[p.cell / band_cells].push(BandPlant { cell: p.cell % band_cells, ..p });
    }
    banded
        .into_par_iter()
        .zip(region.patches.par_chunks_mut(band_cells))
        .enumerate()
        .for_each(|(band, (plants, patches))| step(&mut plants.into_iter(), patches, band * band_cells));
}
