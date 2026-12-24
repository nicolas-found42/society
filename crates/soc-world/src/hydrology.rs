//! Mass-Conserving Shallow-Water (`MaCE`) + Darcy Groundwater Hydrology Solver
//! (Issue #52 Phase 2, US #21).
//!
//! Replaces static precomputed `river_next` pointers with dynamic hydraulic-head flux routing:
//! - Surface water flows across 4-connected cell boundaries strictly down total hydraulic head
//!   `η_i = elevation_m + water_depth_m` across any weir/dam barrier sill
//!   `s_ij = max(elevation_i + obstruction_i, elevation_j + obstruction_j)`.
//! - Building a solid dam (`obstruction_m > 0`) raises the sill so water pools upstream and diverts
//!   into dug canals (`elevation_m` lowered) or overflows laterally while downstream dries!
//! - Computes actual patch flow velocity `(water_vel_x_m_s, water_vel_y_m_s)`, `discharge_m3_s`,
//!   and waterwheel momentum power `0.5 * m_dot * v^2`.
//! - Models sediment erosion/deposition and Darcy subsurface aquifer seepage — all with zero heap
//!   allocations on hot ticks and exact mass + sensible-heat conservation (`INV-01`/`INV-02`).

use crate::patch::{AQUIFER_CAPACITY_KG_M2, SOIL_WATER_CAPACITY_KG_M2, WorldPatch};
use soc_matter::chem;

/// Scratch buffers owned by `FineRegion` so `MaCE` hydrology allocates 0 bytes per step.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HydrologyScratch {
    pub active_wet: Vec<u32>,
    /// Directed flux edges `(from_idx, to_idx, water_kg, dir_x, dir_y, speed_m_s)`.
    pub flux_edges: Vec<(usize, usize, f64, f32, f32, f32)>,
    pub net_vel_x: Vec<f32>,
    pub net_vel_y: Vec<f32>,
    pub net_discharge: Vec<f32>,
}

/// Boundary water & energy exchange across the outer edge of the `FineRegion`.
#[derive(Debug, Clone, Copy, Default)]
pub struct HydrologyBoundaryFlux {
    pub water_kg: f64,
    pub energy_j: f64,
}

/// Step the mass-conserving shallow-water (`MaCE`), sediment transport, and Darcy groundwater
/// aquifer solver over `dt_s` using only pre-allocated `scratch` buffers.
#[allow(clippy::too_many_arguments)]
pub fn step_mace_hydrology(
    patches: &mut [WorldPatch],
    size: usize,
    patch_size_m: f64,
    gravity_m_s2: f64,
    inflow_sources: &[(u32, f64)],
    inflow_temp_k: f64,
    dt_s: f64,
    scratch: &mut HydrologyScratch,
) -> HydrologyBoundaryFlux {
    let mut bflux = HydrologyBoundaryFlux::default();
    let total = size * size;
    if dt_s <= 0.0 || patches.len() != total || size < 2 {
        return bflux;
    }

    let area = patch_size_m * patch_size_m;
    let inv_rho_area = 1.0 / (1000.0 * area);
    let g = gravity_m_s2.max(0.5);
    let cw = chem::WATER_SPECIFIC_HEAT;

    // 1. Headwater boundary inflow (headwater springs / upstream river entry at region edge).
    let tau_head = (patch_size_m / 0.35).max(1.0);
    let inflow_frac = (1.0 - (-dt_s / tau_head).exp()).clamp(0.0, 0.85);
    for &(src_idx, eq_kg) in inflow_sources {
        let i = src_idx as usize;
        if i >= total {
            continue;
        }
        // Steady-state headwater Dirichlet relaxation: replenishes outflow strictly up to
        // equilibrium channel depth (`eq_kg`) so the river never builds an artificial flood wall!
        let cur = patches[i].ground.flowing_water_kg + patches[i].ground.standing_water_kg;
        let inflow_kg = if cur < eq_kg * 1.10 {
            ((eq_kg * 1.10 - cur) * inflow_frac * 0.55).max(0.0)
        } else {
            0.0
        };
        if inflow_kg > 0.0 {
            let q = inflow_kg * cw * inflow_temp_k.max(274.0);
            patches[i].ground.flowing_water_kg += inflow_kg;
            patches[i].heat_j += q;
            bflux.water_kg += inflow_kg;
            bflux.energy_j += q;
        }
    }

    // 2. Collect active wet cells (O(N) scan with zero allocations; skips dry upland edges).
    scratch.active_wet.clear();
    scratch.flux_edges.clear();
    scratch.net_vel_x.resize(total, 0.0);
    scratch.net_vel_y.resize(total, 0.0);
    scratch.net_discharge.resize(total, 0.0);
    scratch.net_vel_x.fill(0.0);
    scratch.net_vel_y.fill(0.0);
    scratch.net_discharge.fill(0.0);

    // Surface depression-storage runoff threshold (4 mm depth): light rain puddles infiltrate
    // into topsoil locally while rivers, ponds, canals, and heavy runoff route dynamically!
    let wet_thresh_kg = (area * 4.0).max(500.0);
    for (i, p) in patches.iter().enumerate() {
        if p.ground.standing_water_kg + p.ground.flowing_water_kg > wet_thresh_kg {
            scratch.active_wet.push(i as u32);
        }
    }

    // 3. Evaluate 4-connected shallow-water hydraulic head fluxes across all active edges!
    // Use Manning/Chezy speed bounded by CFL stability (max 22% of above-sill excess per edge so
    // total outflow across 4 edges <= 88% of donor water -> strictly positive & mass-conserving!).
    const MANNING_N: f64 = 0.045;
    let dx = patch_size_m.max(1.0);
    for &idx_u32 in &scratch.active_wet {
        let i = idx_u32 as usize;
        let gx = i % size;
        let gy = i / size;
        let wi = patches[i].ground.total_water_kg();
        let zi = f64::from(patches[i].ground.elevation_m);
        let bi = f64::from(patches[i].ground.obstruction_m);
        let di = wi * inv_rho_area;
        let eta_i = zi + di;

        // Check right (+X) and down (+Y) edges AND left/up when neighbor is dry (so wet -> dry spills!).
        let neighbors = [
            (gx + 1 < size, i.wrapping_add(1), 1.0f32, 0.0f32),
            (gy + 1 < size, i.wrapping_add(size), 0.0f32, 1.0f32),
            (gx > 0, i.wrapping_sub(1), -1.0f32, 0.0f32),
            (gy > 0, i.wrapping_sub(size), 0.0f32, -1.0f32),
        ];

        for &(ok, j, dir_x, dir_y) in &neighbors {
            if !ok {
                continue;
            }
            let wj = patches[j].ground.total_water_kg();
            // Avoid double-visiting wet-wet undirected pairs: visit only when `i < j` or neighbor is below wet threshold!
            if wj > wet_thresh_kg && i > j {
                continue;
            }
            let zj = f64::from(patches[j].ground.elevation_m);
            let bj = f64::from(patches[j].ground.obstruction_m);
            let dj = wj * inv_rho_area;
            let eta_j = zj + dj;

            let (src, dst, w_src, z_src, eta_src, eta_dst, sx, sy) = if eta_i > eta_j {
                (i, j, wi, zi, eta_i, eta_j, dir_x, dir_y)
            } else if eta_j > eta_i {
                (j, i, wj, zj, eta_j, eta_i, -dir_x, -dir_y)
            } else {
                continue;
            };

            if w_src <= 1.0 {
                continue;
            }
            // Weir / dam barrier sill between src and dst: if a dam is built on `dst` (`b_dst > 0`),
            // water cannot enter `dst` until `eta_src` exceeds `z_dst + b_dst`!
            let sill = (zi + bi).max(zj + bj);
            let h_over_sill = (eta_src - sill).max(0.0);
            let dh = (eta_src - eta_dst.max(sill)).max(0.0);
            if dh <= 1e-4 || h_over_sill <= 1e-4 {
                continue;
            }
            let slope = (dh / dx).max(1e-5);
            let d_flow = h_over_sill.min(eta_src - z_src).max(1e-4);
            // Fast hardware-fsqrt hydraulic radius scaling (`d^0.75` closely tracks Manning `d^(2/3)` without libm `cbrt`!).
            let d_s = d_flow.sqrt();
            let v_manning = (1.0 / MANNING_N) * (d_flow * d_s).sqrt() * slope.sqrt();
            let v_wave = (g * d_flow).sqrt();
            let speed = v_manning.min(v_wave).min(6.0);
            // Maximum water movable without inverting head or emptying donor:
            let vol_phys = speed * dx * d_flow * dt_s;
            let kg_phys = vol_phys * 1000.0;
            let kg_head_cap = 0.22 * dh * 1000.0 * area;
            let kg_donor_cap = 0.22 * w_src;
            let move_kg = kg_phys.min(kg_head_cap).min(kg_donor_cap);
            if move_kg > 1e-3 {
                scratch.flux_edges.push((src, dst, move_kg, sx, sy, speed as f32));
            }
        }
    }

    // 4. Commit all shallow-water mass, sensible heat, velocity, and sediment erosion/deposition fluxes!
    let inv_1000_dt = 1.0 / (1000.0 * dt_s);
    let mut cached_src = usize::MAX;
    let mut cached_t = 290.0;
    for &(src, dst, kg, dir_x, dir_y, speed) in &scratch.flux_edges {
        let avail = patches[src].ground.total_water_kg();
        let actual_kg = kg.min(avail * 0.95);
        if actual_kg <= 0.0 {
            continue;
        }
        let from_flow = actual_kg.min(patches[src].ground.flowing_water_kg);
        let from_stand = (actual_kg - from_flow).min(patches[src].ground.standing_water_kg);
        let moved = from_flow + from_stand;
        if moved <= 0.0 {
            continue;
        }
        if src != cached_src {
            cached_src = src;
            cached_t = patches[src].temp_k();
        }
        let q = (moved * cw * cached_t).min(patches[src].heat_j);
        patches[src].ground.flowing_water_kg -= from_flow;
        patches[src].ground.standing_water_kg -= from_stand;
        patches[src].heat_j -= q;

        // Moving channel water enters dst as flowing water if fast, else standing water.
        if speed >= 0.08 {
            patches[dst].ground.flowing_water_kg += moved;
        } else {
            patches[dst].ground.standing_water_kg += moved;
        }
        patches[dst].heat_j += q;

        let q_m3_s = (moved * inv_1000_dt) as f32;
        scratch.net_vel_x[src] += dir_x * speed;
        scratch.net_vel_y[src] += dir_y * speed;
        scratch.net_discharge[src] += q_m3_s;
        scratch.net_vel_x[dst] += dir_x * speed * 0.5;
        scratch.net_vel_y[dst] += dir_y * speed * 0.5;
        scratch.net_discharge[dst] += q_m3_s * 0.5;

        // Sediment transport (exact solid mass conservation!): fast flow erodes alluvium & deposits downstream.
        if speed > 0.55 && patches[src].ground.sediment_kg > 1.0 {
            let erod = (patches[src].ground.sediment_kg * 0.002 * f64::from(speed - 0.55)).min(moved * 0.01);
            if erod > 0.0 && patches[src].ground.surface_mat_id == patches[dst].ground.surface_mat_id {
                patches[src].ground.sediment_kg -= erod;
                patches[dst].ground.sediment_kg += erod;
            }
        }
    }

    // 5. Open boundary outflow at perimeter edges so runoff & river discharge leave the region cleanly
    // (books exact conserved `EnvFlux` water & sensible heat!).
    let drain_edge = |patches: &mut [WorldPatch],
                      scratch_vx: &mut [f32],
                      scratch_vy: &mut [f32],
                      scratch_q: &mut [f32],
                      bflux: &mut HydrologyBoundaryFlux,
                      i: usize,
                      dir_x: f32,
                      dir_y: f32,
                      also_standing: bool| {
        if patches[i].ground.obstruction_m >= 0.25 {
            return;
        }
        let w_flow = patches[i].ground.flowing_water_kg;
        let w_stand_excess = if also_standing {
            (patches[i].ground.standing_water_kg - area * 8.0).max(0.0)
        } else {
            0.0
        };
        let avail = w_flow + w_stand_excess;
        if avail <= 1.0 {
            return;
        }
        let d = avail * inv_rho_area;
        let v_out = (g * d * 0.15).sqrt().clamp(0.15, 2.5);
        let frac = (1.0 - (-dt_s * v_out / dx).exp()).clamp(0.0, 0.75);
        let out_kg = avail * frac;
        let out_flow = out_kg.min(w_flow);
        let out_stand = (out_kg - out_flow).min(w_stand_excess);
        let moved = out_flow + out_stand;
        if moved <= 0.0 {
            return;
        }
        let q = patches[i].water_heat_j(moved).min(patches[i].heat_j);
        patches[i].ground.flowing_water_kg -= out_flow;
        patches[i].ground.standing_water_kg -= out_stand;
        patches[i].heat_j -= q;
        bflux.water_kg -= moved;
        bflux.energy_j -= q;
        scratch_vx[i] += dir_x * (v_out as f32);
        scratch_vy[i] += dir_y * (v_out as f32);
        scratch_q[i] += (moved / (1000.0 * dt_s)) as f32;
    };
    let south_row = (size - 1) * size;
    for gx in 0..size {
        drain_edge(patches, &mut scratch.net_vel_x, &mut scratch.net_vel_y, &mut scratch.net_discharge, &mut bflux, south_row + gx, 0.0, 1.0, true);
    }
    for gy in 0..size.saturating_sub(1) {
        drain_edge(patches, &mut scratch.net_vel_x, &mut scratch.net_vel_y, &mut scratch.net_discharge, &mut bflux, gy * size, -1.0, 0.0, true);
        drain_edge(patches, &mut scratch.net_vel_x, &mut scratch.net_vel_y, &mut scratch.net_discharge, &mut bflux, gy * size + (size - 1), 1.0, 0.0, true);
    }

    // 6. Store derived flow velocity/discharge and step Darcy soil <-> groundwater aquifer seepage!
    let darcy_dt = (dt_s / 86_400.0).clamp(0.0, 0.5);
    let soil_cap = area * SOIL_WATER_CAPACITY_KG_M2;
    let aq_cap = area * AQUIFER_CAPACITY_KG_M2;
    let settle_frac = 1.0 - (-dt_s / 3600.0).exp();
    let soil_hi = soil_cap * 0.85;
    let soil_lo = soil_cap * 0.30;
    for (i, p) in patches.iter_mut().enumerate().take(total) {
        let vx = scratch.net_vel_x[i].clamp(-6.0, 6.0);
        let vy = scratch.net_vel_y[i].clamp(-6.0, 6.0);
        p.ground.water_vel_x_m_s = vx;
        p.ground.water_vel_y_m_s = vy;
        p.ground.discharge_m3_s = scratch.net_discharge[i].max(0.0);
        // Slow flowing water settles into standing water when dammed / pooled!
        if p.ground.flowing_water_kg > 0.0 && (vx * vx + vy * vy) < 0.0016 {
            let settle = p.ground.flowing_water_kg * settle_frac;
            p.ground.flowing_water_kg -= settle;
            p.ground.standing_water_kg += settle;
        }
        // Darcy vertical exchange between saturated topsoil and deep aquifer (exact water conservation!).
        if p.ground.soil_water_kg > soil_hi && p.ground.aquifer_water_kg < aq_cap {
            let k_darcy = f64::from(p.ground.permeability_m_s) * 2.5e4;
            let perc = ((p.ground.soil_water_kg - soil_hi) * k_darcy * darcy_dt)
                .min(aq_cap - p.ground.aquifer_water_kg)
                .max(0.0);
            p.ground.soil_water_kg -= perc;
            p.ground.aquifer_water_kg += perc;
        } else if p.ground.soil_water_kg < soil_lo && p.ground.aquifer_water_kg > 10.0 {
            let k_darcy = f64::from(p.ground.permeability_m_s) * 1e4;
            let rise = ((soil_lo - p.ground.soil_water_kg) * 0.35 * k_darcy * darcy_dt)
                .min(p.ground.aquifer_water_kg * 0.05)
                .max(0.0);
            p.ground.aquifer_water_kg -= rise;
            p.ground.soil_water_kg += rise;
        }
        // Regional subsurface groundwater baseflow outflow (books exact boundary flux `bflux`!).
        let aq_eq = aq_cap * 0.55;
        if p.ground.aquifer_water_kg > aq_eq {
            let drain = ((p.ground.aquifer_water_kg - aq_eq) * 0.08 * darcy_dt).max(0.0);
            let q = p.water_heat_j(drain).min(p.heat_j);
            p.ground.aquifer_water_kg -= drain;
            p.heat_j -= q;
            bflux.water_kg -= drain;
            bflux.energy_j -= q;
        }
    }

    bflux
}
