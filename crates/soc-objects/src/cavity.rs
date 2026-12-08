//! 3D geometric flood-fill cavity & containment evaluation (Issue #52 Phase 2, US #19).
//!
//! Replaces legacy `EnclosureMetrics` and `StoragePlacement` tags with pure 3D solid-geometry
//! evaluation:
//! - Hollow shells (bowls, pots, crucibles, pipes, domes) derive liquid retention, rain shielding,
//!   and vapor/gas trapping directly from `aperture_dir` vs gravity, `hollow_vol_m3`, and wall `porosity_0_1`.
//! - Multi-part structures project all solid `PhysicalPart`s onto a deterministic stack-allocated
//!   `8 × 8 × 8` local voxel grid and run a 6-neighbor exterior BFS flood-fill to compute enclosed
//!   volume, overhead rain shielding, lateral wind/gas enclosure, thermal resistance `R`, and
//!   physical containment footprint (`contains_pos`).

use crate::part::{AssemblyInstance, ShapePrimitive};
use serde::{Deserialize, Serialize};
use soc_core::{CanonicalHasher, WorldPos};

/// Geometrically derived 3D cavity/enclosure state of an `AssemblyInstance`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CavityState {
    /// Enclosed interior volume (m^3) discovered by 3D flood-fill or hollow shell geometry.
    pub interior_vol_m3: f32,
    /// Fraction `[0..1]` of interior shielded from overhead `+Z` rain rays by solid walls/roof.
    pub overhead_cover_0_1: f32,
    /// Fraction `[0..1]` of lateral perimeter blocked against wind / convective gas escape.
    pub lateral_enclosure_0_1: f32,
    /// Wall effective thermal resistance (`m^2·K/W`) computed from `thickness / k_thermal`.
    pub insulation_r: f32,
    /// Liquid volume (`m^3`) this cavity can hold against gravity given aperture orientation & porosity.
    pub liquid_capacity_m3: f32,
    /// Effective wall porosity `[0..1]` (sintered ceramic / stone / metal ≈ 0, raw clay ≈ 0.35).
    pub wall_porosity_0_1: f32,
    /// Footprint half-radius (`m`) for physical spatial containment checks (`contains_pos`).
    pub footprint_radius_m: f32,
    /// Derived interior air temperature (K).
    pub interior_temp_k: f32,
    /// Derived interior relative humidity `[0..1]`.
    pub interior_humidity: f32,
    /// Derived interior oxygen fraction (drops inside kilns/furnaces enabling reducing atmospheres!).
    pub interior_o2_frac: f32,
}

impl CavityState {
    /// True when the enclosed cavity is physically large enough and covered enough for a human to shelter inside.
    #[inline]
    pub fn can_shelter_person(&self) -> bool {
        self.interior_vol_m3 >= 1.0 && (self.overhead_cover_0_1 >= 0.35 || self.lateral_enclosure_0_1 >= 0.45)
    }

    /// True when the cavity physically blocks rain & holds dry items (e.g. roofed chamber or covered vessel).
    #[inline]
    pub fn shelters_contents(&self) -> bool {
        self.overhead_cover_0_1 >= 0.45 && self.interior_vol_m3 >= 0.05
    }

    /// True when the cavity can retain free liquid against gravity without leaking through porous walls.
    #[inline]
    pub fn holds_liquid(&self) -> bool {
        self.liquid_capacity_m3 >= 1e-4 && self.wall_porosity_0_1 < 0.25
    }

    /// True when a world position lies physically inside this cavity's 2D/3D spatial footprint.
    #[inline]
    pub fn contains_pos(&self, cavity_origin: WorldPos, target: WorldPos) -> bool {
        if cavity_origin.layer != target.layer {
            return false;
        }
        let r = f64::from(self.footprint_radius_m.max(0.35));
        let dx = target.x_m - cavity_origin.x_m;
        let dy = target.y_m - cavity_origin.y_m;
        dx * dx + dy * dy <= r * r
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_f32(self.interior_vol_m3);
        h.write_f32(self.overhead_cover_0_1);
        h.write_f32(self.lateral_enclosure_0_1);
        h.write_f32(self.insulation_r);
        h.write_f32(self.liquid_capacity_m3);
        h.write_f32(self.wall_porosity_0_1);
        h.write_f32(self.footprint_radius_m);
        h.write_f32(self.interior_temp_k);
        h.write_f32(self.interior_humidity);
        h.write_f32(self.interior_o2_frac);
    }
}

/// Evaluate 3D solid/cavity geometry of an `AssemblyInstance` using stack-allocated `8×8×8` voxel
/// exterior BFS flood-fill (zero heap allocations, bit-deterministic).
pub fn evaluate_cavity(
    assembly: &AssemblyInstance,
    ambient_temp_k: f32,
    ambient_humidity: f32,
) -> Option<CavityState> {
    if assembly.parts.is_empty() {
        return None;
    }

    // 1. Check wall thermal resistance & average porosity from actual part materials & geometry.
    let mut weighted_r = 0.0f32;
    let mut weighted_por = 0.0f32;
    let mut total_mass = 0.0f32;
    let mut shell_vol_m3 = 0.0f32;
    let mut shell_liquid_m3 = 0.0f32;
    let mut shell_overhead = 0.0f32;
    let mut shell_lateral = 0.0f32;
    let mut max_span = 0.0f32;

    for p in &assembly.parts {
        let props = p.props();
        let m = p.mass_kg.max(1e-4);
        let wall_t = if p.geom.shape == ShapePrimitive::Shell {
            p.geom.wall_thickness_m.max(0.002)
        } else {
            p.geom.thickness_m.max(0.002)
        };
        let r_part = wall_t / props.thermal_cond_w_mk.max(0.02);
        weighted_r += r_part * m;
        weighted_por += p.geom.porosity_0_1 * m;
        total_mass += m;
        max_span = max_span.max(p.geom.length_m).max(p.geom.width_m);

        if p.geom.hollow_vol_m3 > 1e-5 {
            let v = p.geom.hollow_vol_m3;
            let up_dot = p.geom.aperture_dir[2]; // +1 = open upward (bowl/pot), -1 = open downward (dome/roof)
            let seal = (1.0 - p.geom.porosity_0_1).clamp(0.0, 1.0);
            shell_vol_m3 += v;
            // Upward-opening hollow shell retains liquid if wall porosity is low!
            if up_dot > 0.25 && p.geom.porosity_0_1 < 0.25 {
                let tilt_fill = ((up_dot - 0.25) / 0.75).clamp(0.0, 1.0);
                shell_liquid_m3 += v * tilt_fill * seal;
            }
            // Downward-opening shell (dome/roof) shields from overhead rain; enclosed crucible traps heat/gas.
            if up_dot < -0.2 {
                shell_overhead = shell_overhead.max((-up_dot * seal).clamp(0.0, 1.0));
                shell_lateral = shell_lateral.max((0.75 * seal).clamp(0.0, 1.0));
            } else {
                let area = (p.geom.length_m * p.geom.width_m).max(1e-4);
                let ap_frac = (p.geom.aperture_area_m2 / area).clamp(0.0, 1.0);
                shell_lateral = shell_lateral.max(((1.0 - 0.5 * ap_frac) * seal).clamp(0.0, 1.0));
                if ap_frac < 0.35 {
                    shell_overhead = shell_overhead.max(((1.0 - ap_frac) * seal).clamp(0.0, 1.0));
                }
            }
        }
    }

    let wall_porosity_0_1 = (weighted_por / total_mass.max(1e-4)).clamp(0.0, 1.0);
    let insulation_r = (weighted_r / total_mass.max(1e-4)).clamp(0.04, 10.0);

    // 2. Multi-part 3D geometric flood-fill on a stack-allocated 8x8x8 grid when >= 3 parts exist.
    let mut voxel_interior_vol = 0.0f32;
    let mut voxel_overhead = 0.0f32;
    let mut voxel_lateral = 0.0f32;
    let mut voxel_liquid_m3 = 0.0f32;
    let mut voxel_radius_m = (max_span * 0.5).max(0.2);

    if assembly.parts.len() >= 3 {
        // Compute 3D bounding box of all parts in local assembly space.
        let mut min_p = [f32::INFINITY; 3];
        let mut max_p = [f32::NEG_INFINITY; 3];
        let mut any_explicit_offset = false;
        for p in &assembly.parts {
            if p.geom.local_offset_m.iter().any(|&v| v.abs() > 1e-4) {
                any_explicit_offset = true;
            }
        }
        // If parts have explicit 3D local offsets (walls/roof/floor), use them directly;
        // otherwise place joined panels deterministically around a convex perimeter + roof layout
        // using each part's actual dimensions so flood-fill reflects true surface coverage!
        let mut boxes: [([f32; 3], [f32; 3]); 16] = [([0.0; 3], [0.0; 3]); 16];
        let count = assembly.parts.len().min(16);
        let total_panel_area: f32 = assembly.parts[..count]
            .iter()
            .map(|p| p.geom.length_m * p.geom.width_m)
            .sum();
        let dome_r = (total_panel_area / (2.0 * std::f32::consts::PI)).sqrt().clamp(0.25, 4.0);

        for (i, p) in assembly.parts[..count].iter().enumerate() {
            let (cx, cy, cz, hx, hy, hz) = if any_explicit_offset {
                let c = p.geom.local_offset_m;
                (
                    c[0],
                    c[1],
                    c[2],
                    (p.geom.length_m * 0.5).max(0.04),
                    (p.geom.width_m * 0.5).max(0.04),
                    (p.geom.thickness_m * 0.5).max(0.04),
                )
            } else if i + 1 == count && count >= 3 {
                // Overhead roof panel spanning the dome top.
                (0.0, 0.0, dome_r * 0.95, dome_r, dome_r, (p.geom.thickness_m * 0.5).max(0.08))
            } else {
                // Perimeter wall panels arranged radially around the enclosure interior.
                let n_walls = (count - 1).max(1) as f32;
                let ang = (i as f32) * std::f32::consts::TAU / n_walls;
                let wall_t = (p.geom.thickness_m * 0.5).max(0.08);
                let wall_w = (p.geom.length_m * 0.5).min(dome_r * 1.1).max(0.12);
                let wall_h = (p.geom.width_m * 0.5).min(dome_r * 0.85).max(0.15);
                let (hx, hy) = if ang.cos().abs() >= ang.sin().abs() {
                    (wall_t, wall_w)
                } else {
                    (wall_w, wall_t)
                };
                (
                    ang.cos() * dome_r * 0.85,
                    ang.sin() * dome_r * 0.85,
                    wall_h,
                    hx,
                    hy,
                    wall_h,
                )
            };
            let lo = [cx - hx, cy - hy, cz - hz];
            let hi = [cx + hx, cy + hy, cz + hz];
            boxes[i] = (lo, hi);
            for a in 0..3 {
                min_p[a] = min_p[a].min(lo[a]);
                max_p[a] = max_p[a].max(hi[a]);
            }
        }

        // Pad exterior by 1 voxel shell on all 6 sides so exterior BFS starts cleanly outside.
        const G: usize = 8;
        let span = [
            (max_p[0] - min_p[0]).max(0.2),
            (max_p[1] - min_p[1]).max(0.2),
            (max_p[2] - min_p[2]).max(0.2),
        ];
        voxel_radius_m = 0.5 * span[0].max(span[1]);
        let cell = [span[0] / 6.0, span[1] / 6.0, span[2] / 6.0];
        let origin = [min_p[0] - cell[0], min_p[1] - cell[1], min_p[2] - cell[2]];

        // Rasterize solid parts onto 8x8x8 grid (0 = air, 1 = solid).
        let mut solid = [0u8; G * G * G];
        let idx = |x: usize, y: usize, z: usize| (z * G + y) * G + x;
        for z in 0..G {
            let vz0 = origin[2] + (z as f32) * cell[2];
            let vz1 = vz0 + cell[2];
            for y in 0..G {
                let vy0 = origin[1] + (y as f32) * cell[1];
                let vy1 = vy0 + cell[1];
                for x in 0..G {
                    let vx0 = origin[0] + (x as f32) * cell[0];
                    let vx1 = vx0 + cell[0];
                    for &(lo, hi) in &boxes[..count] {
                        if vx1 > lo[0] && vx0 < hi[0] && vy1 > lo[1] && vy0 < hi[1] && vz1 > lo[2] && vz0 < hi[2] {
                            solid[idx(x, y, z)] = 1;
                            break;
                        }
                    }
                }
            }
        }

        // 6-neighbor BFS flood-fill from outer air boundary (ignoring -Z ground plane which is closed by soil).
        let mut outside = [0u8; G * G * G];
        let mut queue = [0u16; G * G * G];
        let mut q_head = 0usize;
        let mut q_tail = 0usize;
        for z in 0..G {
            for y in 0..G {
                for x in 0..G {
                    let on_air_edge = x == 0 || x == G - 1 || y == 0 || y == G - 1 || z == G - 1;
                    let k = idx(x, y, z);
                    if on_air_edge && solid[k] == 0 {
                        outside[k] = 1;
                        queue[q_tail] = k as u16;
                        q_tail += 1;
                    }
                }
            }
        }
        while q_head < q_tail {
            let cur = queue[q_head] as usize;
            q_head += 1;
            let x = cur % G;
            let y = (cur / G) % G;
            let z = cur / (G * G);
            let neighbors = [
                (x.wrapping_sub(1), y, z, x > 0),
                (x + 1, y, z, x + 1 < G),
                (x, y.wrapping_sub(1), z, y > 0),
                (x, y + 1, z, y + 1 < G),
                (x, y, z.wrapping_sub(1), z > 0),
                (x, y, z + 1, z + 1 < G),
            ];
            for (nx, ny, nz, ok) in neighbors {
                if !ok {
                    continue;
                }
                let nk = idx(nx, ny, nz);
                if solid[nk] == 0 && outside[nk] == 0 {
                    outside[nk] = 1;
                    queue[q_tail] = nk as u16;
                    q_tail += 1;
                }
            }
        }

        // Count both strictly trapped interior voxels AND roof-covered sheltered air voxels!
        let vox_vol = cell[0] * cell[1] * cell[2];
        let mut enclosed_voxels = 0u32;
        let mut covered_voxels = 0u32;
        let mut lateral_blocked_faces = 0u32;
        let mut lateral_total_faces = 0u32;
        let mut floor_sealed_voxels = 0u32;

        for z in 1..(G - 1) {
            for y in 1..(G - 1) {
                for x in 1..(G - 1) {
                    let k = idx(x, y, z);
                    if solid[k] != 0 {
                        continue;
                    }
                    let has_roof = ((z + 1)..G).any(|zz| solid[idx(x, y, zz)] != 0);
                    let trapped = outside[k] == 0;
                    if trapped || has_roof {
                        // Count how many of the 4 horizontal rays hit a solid wall!
                        let mut blocked = 0u32;
                        if (0..x).any(|xx| solid[idx(xx, y, z)] != 0) { blocked += 1; }
                        if ((x + 1)..G).any(|xx| solid[idx(xx, y, z)] != 0) { blocked += 1; }
                        if (0..y).any(|yy| solid[idx(x, yy, z)] != 0) { blocked += 1; }
                        if ((y + 1)..G).any(|yy| solid[idx(x, yy, z)] != 0) { blocked += 1; }
                        if trapped || blocked >= 2 {
                            enclosed_voxels += 1;
                            if has_roof {
                                covered_voxels += 1;
                            }
                            lateral_blocked_faces += blocked;
                            lateral_total_faces += 4;
                            let has_floor = (0..z).any(|zz| solid[idx(x, y, zz)] != 0);
                            if has_floor && blocked == 4 {
                                floor_sealed_voxels += 1;
                            }
                        }
                    }
                }
            }
        }

        if enclosed_voxels > 0 {
            let joint_tightness = if assembly.joints.is_empty() {
                0.80
            } else {
                assembly.joints.iter().map(|j| j.tightness_0_1).sum::<f32>() / (assembly.joints.len() as f32)
            };
            let seal = (1.0 - wall_porosity_0_1).clamp(0.05, 1.0) * (0.4 + 0.6 * joint_tightness);
            voxel_interior_vol = (enclosed_voxels as f32) * vox_vol;
            voxel_overhead = ((covered_voxels as f32) / (enclosed_voxels as f32) * seal).clamp(0.0, 1.0);
            voxel_lateral = ((lateral_blocked_faces as f32) / (lateral_total_faces.max(1) as f32) * seal).clamp(0.0, 1.0);
            if wall_porosity_0_1 < 0.25 {
                voxel_liquid_m3 = (floor_sealed_voxels as f32) * vox_vol * seal;
            }
        }
    }

    let interior_vol_m3 = shell_vol_m3.max(voxel_interior_vol);
    if interior_vol_m3 < 1e-4 {
        return None;
    }

    let overhead_cover_0_1 = shell_overhead.max(voxel_overhead).clamp(0.0, 1.0);
    let lateral_enclosure_0_1 = shell_lateral.max(voxel_lateral).clamp(0.0, 1.0);
    let liquid_capacity_m3 = shell_liquid_m3.max(voxel_liquid_m3);

    // Interior air temp warms toward hot walls/embers inside enclosed kilns or shelters.
    let max_wall_t = assembly.parts.iter().map(|p| p.temp_k).fold(ambient_temp_k, f32::max);
    let trap = (0.5 * lateral_enclosure_0_1 + 0.5 * overhead_cover_0_1).clamp(0.0, 1.0);
    let interior_temp_k = ambient_temp_k + (max_wall_t - ambient_temp_k) * (0.45 * trap);
    let interior_humidity = (ambient_humidity * (1.0 - 0.35 * overhead_cover_0_1)).clamp(0.05, 1.0);
    // Active combustion inside a tight cavity depletes interior O2 (creating reducing furnace atmosphere!).
    let interior_o2_frac = if assembly.is_burning() {
        (0.21 * (1.0 - 0.65 * lateral_enclosure_0_1)).clamp(0.04, 0.21)
    } else {
        0.21
    };

    Some(CavityState {
        interior_vol_m3,
        overhead_cover_0_1,
        lateral_enclosure_0_1,
        insulation_r,
        liquid_capacity_m3,
        wall_porosity_0_1,
        footprint_radius_m: voxel_radius_m.max((interior_vol_m3.cbrt() * 0.65).max(0.2)),
        interior_temp_k,
        interior_humidity,
        interior_o2_frac,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::part::{JointDof, PartGeometry, PhysicalJoint, PhysicalPart};
    use soc_core::{AssemblyId, PartId};
    use soc_matter::{Element, MatterSample, archetype_sample};

    #[test]
    fn upward_sintered_shell_holds_water_while_porous_or_inverted_shell_does_not() {
        // Porous raw wet clay bowl leaks water.
        let mut geom_raw = PartGeometry::shell(0.22, 0.22, 0.14, 0.012, 0.004, [0.0, 0.0, 1.0], 0.35, 0.9);
        let raw_clay = PhysicalPart::from_matter(PartId(1), archetype_sample(8, 0.9, 293.0), 0.0, geom_raw.clone());
        let asm_raw = AssemblyInstance::single_part(AssemblyId(1), WorldPos::default(), raw_clay, None, 0);
        let cav_raw = evaluate_cavity(&asm_raw, 293.0, 0.5).expect("shell cavity");
        assert!(!cav_raw.holds_liquid(), "porous raw clay leaks water");

        // Fired low-porosity ceramic bowl holds water!
        geom_raw.porosity_0_1 = 0.02;
        let fired = PhysicalPart::from_matter(PartId(2), archetype_sample(9, 0.9, 293.0), 0.0, geom_raw.clone());
        let asm_fired = AssemblyInstance::single_part(AssemblyId(2), WorldPos::default(), fired, None, 0);
        let cav_fired = evaluate_cavity(&asm_fired, 293.0, 0.5).expect("ceramic bowl cavity");
        assert!(cav_fired.holds_liquid(), "sintered ceramic bowl holds water");
        assert!(cav_fired.liquid_capacity_m3 > 0.003);

        // Turn the same ceramic bowl upside down -> spills water, blocks rain from above!
        let mut geom_inv = geom_raw;
        geom_inv.aperture_dir = [0.0, 0.0, -1.0];
        let inv = PhysicalPart::from_matter(PartId(3), archetype_sample(9, 0.9, 293.0), 0.0, geom_inv);
        let asm_inv = AssemblyInstance::single_part(AssemblyId(3), WorldPos::default(), inv, None, 0);
        let cav_inv = evaluate_cavity(&asm_inv, 293.0, 0.5).expect("inverted dome cavity");
        assert!(!cav_inv.holds_liquid());
        assert!(cav_inv.overhead_cover_0_1 > 0.8);
    }

    #[test]
    fn flood_fill_detects_multi_part_3d_walled_shelter() {
        // 4 wood walls + 1 overhead wood roof placed around a 2m x 2m x 2m interior.
        let wall_spec = [
            ([-1.0, 0.0, 1.0], (0.15, 2.0, 2.0)),
            ([1.0, 0.0, 1.0], (0.15, 2.0, 2.0)),
            ([0.0, -1.0, 1.0], (2.0, 0.15, 2.0)),
            ([0.0, 1.0, 1.0], (2.0, 0.15, 2.0)),
            ([0.0, 0.0, 2.05], (2.2, 2.2, 0.15)),
        ];
        let mut asm = AssemblyInstance::single_part(
            AssemblyId(10),
            WorldPos::new(10.0, 10.0, 0),
            {
                let (off, (lx, ly, lz)) = wall_spec[0];
                let mut g = PartGeometry::from_box_and_edge(lx, ly, lz, 40.0, 5000.0, 1.5);
                g.local_offset_m = off;
                g.porosity_0_1 = 0.05;
                PhysicalPart::from_matter(PartId(10), archetype_sample(26, 40.0, 290.0), 0.0, g)
            },
            None,
            0,
        );
        for (i, &(off, (lx, ly, lz))) in wall_spec.iter().enumerate().skip(1) {
            let mut g = PartGeometry::from_box_and_edge(lx, ly, lz, 40.0, 5000.0, 1.5);
            g.local_offset_m = off;
            g.porosity_0_1 = 0.05;
            asm.parts.push(PhysicalPart::from_matter(
                PartId(10 + i as u64),
                archetype_sample(26, 40.0, 290.0),
                0.0,
                g,
            ));
            asm.joints.push(PhysicalJoint::rigid(
                0,
                i as u16,
                MatterSample::pure_element(Element::C, 0.05, 290.0),
                0.9,
            ));
        }
        let cav = evaluate_cavity(&asm, 275.0, 0.8).expect("3D flood-fill cavity");
        assert!(cav.can_shelter_person(), "vol={}, cover={}, lat={}", cav.interior_vol_m3, cav.overhead_cover_0_1, cav.lateral_enclosure_0_1);
        assert!(cav.overhead_cover_0_1 > 0.7);
        assert!(cav.lateral_enclosure_0_1 > 0.7);
        assert!(cav.contains_pos(asm.pos, WorldPos::new(10.3, 10.2, 0)));
        assert!(!cav.contains_pos(asm.pos, WorldPos::new(20.0, 10.0, 0)));
        // Suppress unused import warning check
        let _ = JointDof::Rigid;
    }
}
