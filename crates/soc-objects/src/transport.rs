//! Transport properties derived from the same geometry and joints used by the other solvers.
use crate::{AssemblyInstance, JointDof, ShapePrimitive};

impl AssemblyInstance {
    /// Load that a level beam spanning one water cell can support in simple bending.
    pub fn deck_load_kg(&self, span_m: f64) -> f64 {
        if self.structural_condition_0_1 < 0.25 || span_m <= 0.0 {
            return 0.0;
        }
        self.parts
            .iter()
            .filter(|p| {
                f64::from(p.geom.length_m) >= span_m
                    && p.geom.width_m >= 0.3
                    && p.geom.thickness_m > 0.03
                    && matches!(
                        p.geom.shape,
                        ShapePrimitive::Rod | ShapePrimitive::Plate | ShapePrimitive::Prism
                    )
            })
            .map(|p| {
                let section = f64::from(p.geom.width_m * p.geom.thickness_m.powi(2)) / 6.0;
                4.0 * section * f64::from(p.props().tensile_mpa) * 1e6 / (9.81 * span_m * 3.0)
            })
            .sum::<f64>()
            * f64::from(self.structural_condition_0_1)
    }

    /// A transverse rotating bearing carries only the load its joint can hold.
    pub fn axle_load_kg(&self) -> f64 {
        self.joints
            .iter()
            .filter_map(|j| {
                let JointDof::Revolute { axis } = j.dof else {
                    return None;
                };
                let wheel = self.parts.get(usize::from(j.part_b_idx))?;
                (axis[2].abs() < 0.3
                    && wheel.geom.width_m >= 0.15
                    && wheel.geom.thickness_m < 0.4 * wheel.geom.width_m)
                    .then_some(f64::from(j.shear_limit_n * j.tightness_0_1) / 9.81)
            })
            .sum::<f64>()
            * f64::from(self.structural_condition_0_1)
    }

    /// Buoyant reserve below the rim after subtracting the actual assembly and contained liquid.
    pub fn buoyant_payload_kg(&self) -> f64 {
        let displacement: f64 = self
            .parts
            .iter()
            .map(|p| {
                let solid_m3 =
                    p.cached_dry_kg() / (1000.0 * f64::from(p.props().density_g_cm3).max(0.05));
                let cavity =
                    if p.geom.shape == ShapePrimitive::Shell && p.geom.aperture_dir[2] > 0.65 {
                        f64::from(p.geom.hollow_vol_m3 * (1.0 - p.geom.porosity_0_1))
                    } else {
                        0.0
                    };
                1000.0 * (solid_m3 + cavity)
            })
            .sum();
        (0.8 * displacement * f64::from(self.structural_condition_0_1) - self.total_mass_kg())
            .max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PartGeometry, PhysicalJoint, PhysicalPart};
    use soc_core::{AssemblyId, PartId, WorldPos};
    use soc_matter::{MatterSample, archetype_sample};

    #[test]
    fn a_short_beam_or_locked_axle_cannot_support_transport() {
        let beam = PartGeometry::from_box_and_edge(6.0, 0.65, 0.18, 80.0, 100.0, 0.5);
        let part =
            PhysicalPart::from_matter(PartId(1), archetype_sample(4, 80.0, 293.0), 0.0, beam);
        let mut a =
            AssemblyInstance::single_part(AssemblyId(1), WorldPos::default(), part, None, 0);
        assert!(a.deck_load_kg(5.0) > 70.0);
        assert_eq!(a.deck_load_kg(7.0), 0.0);
        let wheel = PartGeometry::from_box_and_edge(0.5, 0.5, 0.08, 3.0, 100.0, 0.5);
        a.parts.push(PhysicalPart::from_matter(
            PartId(2),
            archetype_sample(4, 3.0, 293.0),
            0.0,
            wheel,
        ));
        a.joints
            .push(PhysicalJoint::rigid(0, 1, MatterSample::default(), 1.0));
        assert_eq!(a.axle_load_kg(), 0.0);
        a.joints[0].dof = JointDof::Revolute {
            axis: [0.0, 1.0, 0.0],
        };
        assert!(a.axle_load_kg() > 0.0);
    }
}
