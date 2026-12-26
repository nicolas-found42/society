//! A window onto the air between two people who touch, drawn molecule by molecule.

use eframe::egui;
use soc_core::{AgentId, SkinZone};
use soc_matter::molecules::{AirSample, Gas};
use soc_sim::{HumanAgent, Simulation, touch};

/// Size of the picture in pixels, and how large each of them is drawn.
const WIDTH: usize = 102;
const HEIGHT: usize = 48;
const SCALE: f32 = 3.0;
/// Pixels of skin at the edge of the picture.
const SKIN: usize = 8;
/// Picoseconds that pass for the molecules in one second on screen.
const PS_PER_S: f32 = 20.0;
/// Molecules of nitrogen and oxygen in the window.
const AIR: usize = 282;

const NIGHT: [u8; 3] = [16, 20, 30];
const NITROGEN: [u8; 3] = [92, 140, 226];
const OXYGEN: [u8; 3] = [232, 84, 68];
const CARBON: [u8; 3] = [150, 152, 160];
const WATER: [u8; 3] = [120, 226, 238];
const HYDROGEN: [u8; 3] = [244, 250, 252];

/// The sample on screen and whom it belongs to.
#[derive(Default)]
pub struct AirView {
    shown: Option<(AgentId, Option<AgentId>, AirSample)>,
    texture: Option<egui::TextureHandle>,
}

impl AirView {
    /// Show the air on the skin of `person`, up to the skin of whoever touches them most. The
    /// molecules keep moving while the game is paused, because people rarely touch for long.
    pub fn show(&mut self, ui: &mut egui::Ui, sim: &Simulation, person: Option<AgentId>) {
        let Some(idx) = person.and_then(|id| sim.humans.iter().position(|h| h.id == id && h.alive)) else {
            ui.label("Click a living person on the map to see the air on their skin.");
            return;
        };
        let h = &sim.humans[idx];
        let touching = touch::touching(&sim.humans, idx, 0..sim.humans.len());
        let nearest = touching.into_iter().max_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, area_m2)| (&sim.humans[i], area_m2));
        let other = nearest.map(|(other, _)| other);
        let skins_k = [
            skin_k(h),
            other.map_or_else(|| sim.region.patch_at_pos(h.pos.x_m, h.pos.y_m).air.temp_k, skin_k),
        ];

        let key = (h.id, other.map(|o| o.id));
        if self.shown.as_ref().is_none_or(|(a, b, _)| (*a, *b) != key) {
            // Between two people the air is half breath: 2% carbon dioxide and 4% water.
            let trace = if other.is_some() { [6, 12] } else { [0, 6] };
            self.shown = Some((key.0, key.1, AirSample::between_skins(skins_k, AIR, trace, h.id.raw())));
        }
        let Some((_, _, air)) = &mut self.shown else { return };
        air.set_skins_k(skins_k);
        air.advance(ui.input(|i| i.stable_dt).min(0.1) * PS_PER_S);
        ui.ctx().request_repaint();

        match other {
            Some(other) => ui.heading(format!("Air between #{} and #{}", h.id.raw(), other.id.raw())),
            None => ui.heading(format!("Air on the skin of #{}", h.id.raw())),
        };
        let image = paint(air, other.is_some());
        let texture = self
            .texture
            .get_or_insert_with(|| ui.ctx().load_texture("air_view", image.clone(), egui::TextureOptions::NEAREST));
        texture.set(image, egui::TextureOptions::NEAREST);
        ui.image((texture.id(), egui::vec2(WIDTH as f32, HEIGHT as f32) * SCALE));

        egui::Grid::new("gases").show(ui, |ui| {
            for (i, gas) in Gas::ALL.into_iter().enumerate() {
                let count = air.molecules().filter(|(g, _, _)| *g == gas).count();
                let [r, g, b] = color(gas);
                ui.colored_label(egui::Color32::from_rgb(r, g, b), format!("\u{25a0} {} {count}", name(gas)));
                if i % 2 == 1 {
                    ui.end_row();
                }
            }
        });
        ui.label(format!(
            "Each shape is one real molecule. This is {:.0} nanometers of air, slowed down 50 billion times.",
            air.side_nm()
        ));
        ui.separator();
        let celsius = |k: f32| k - 273.15;
        if let Some((other, area_m2)) = nearest {
            ui.label(format!("Skin: {:.1} °C on the left, {:.1} °C on the right.", celsius(skins_k[0]), celsius(skins_k[1])));
            let gained_w = touch::warmth_w(h, other, area_m2, false);
            let (from, to) = if gained_w < 0.0 { (h, other) } else { (other, h) };
            ui.label(format!(
                "They press {:.0} cm² of skin together. {:.2} W of warmth flows from #{} to #{}.",
                area_m2 * 1e4,
                gained_w.abs(),
                from.id.raw(),
                to.id.raw()
            ));
        } else {
            ui.label(format!("Skin: {:.1} °C. Air: {:.1} °C. Nobody touches them.", celsius(skins_k[0]), celsius(skins_k[1])));
        }
    }
}

fn skin_k(h: &HumanAgent) -> f32 {
    h.anatomy.skin_zone(SkinZone::Torso).temp_k
}

const fn name(gas: Gas) -> &'static str {
    match gas {
        Gas::Nitrogen => "nitrogen",
        Gas::Oxygen => "oxygen",
        Gas::CarbonDioxide => "carbon dioxide",
        Gas::Water => "water",
    }
}

const fn color(gas: Gas) -> [u8; 3] {
    match gas {
        Gas::Nitrogen => NITROGEN,
        Gas::Oxygen => OXYGEN,
        Gas::CarbonDioxide => CARBON,
        Gas::Water => WATER,
    }
}

/// Atoms of a molecule as pixels around its middle, before it turns.
const fn atoms(gas: Gas) -> &'static [(i32, i32, [u8; 3])] {
    match gas {
        Gas::Nitrogen => &[(0, 0, NITROGEN), (1, 0, NITROGEN)],
        Gas::Oxygen => &[(0, 0, OXYGEN), (1, 0, OXYGEN)],
        Gas::CarbonDioxide => &[(-1, 0, OXYGEN), (0, 0, CARBON), (1, 0, OXYGEN)],
        Gas::Water => &[(0, 0, WATER), (1, 0, HYDROGEN), (0, 1, HYDROGEN)],
    }
}

/// Draw the sample with a skin on the left and, if `two_skins`, another on the right. Molecules
/// farther from the viewer are darker, and each turns a quarter for every nanometer it flies.
fn paint(air: &AirSample, two_skins: bool) -> egui::ColorImage {
    let rgb = |[r, g, b]: [u8; 3], light: f32| {
        let [r, g, b] = [r, g, b].map(|c| (f32::from(c) * light) as u8);
        egui::Color32::from_rgb(r, g, b)
    };
    let mut image = egui::ColorImage::new([WIDTH, HEIGHT], rgb(NIGHT, 1.0));
    let span = WIDTH - SKIN * (1 + usize::from(two_skins));
    let side = air.side_nm();
    let px_per_nm = span as f32 / side;

    let mut molecules: Vec<_> = air.molecules().map(|(gas, p, _)| (gas, [p[0], p[1].rem_euclid(side), p[2].rem_euclid(side)])).collect();
    molecules.sort_by(|(_, a), (_, b)| b[2].total_cmp(&a[2]));
    for (gas, [x, y, z]) in molecules {
        let light = 1.0 - 0.6 * z / side;
        let (cx, cy) = ((x * px_per_nm) as i32, (y * px_per_nm) as i32);
        for &(dx, dy, rgb_atom) in atoms(gas) {
            let (dx, dy) = match (x + y + z) as i32 % 4 {
                0 => (dx, dy),
                1 => (-dy, dx),
                2 => (-dx, -dy),
                _ => (dy, -dx),
            };
            let (px, py) = (cx + dx, cy + dy);
            if (0..span as i32).contains(&px) && (0..HEIGHT as i32).contains(&py) {
                image[(px as usize + SKIN, py as usize)] = rgb(rgb_atom, light);
            }
        }
    }

    for y in 0..HEIGHT {
        for depth in 0..SKIN {
            // Lightest at the surface, with a few darker pores.
            let pore = (depth * 5 + y * 3) % 11 == 0;
            let light = 1.0 - 0.05 * depth as f32 - if pore { 0.12 } else { 0.0 };
            image[(SKIN - 1 - depth, y)] = rgb([226, 164, 124], light);
            if two_skins {
                image[(WIDTH - SKIN + depth, y)] = rgb([190, 128, 94], light);
            }
        }
    }
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_gas_can_be_told_apart_between_two_skins() {
        let mut air = AirSample::between_skins([307.0, 303.0], AIR, [40, 40], 3);
        air.advance(20.0);
        let image = paint(&air, true);
        let has = |[r, g, b]: [u8; 3]| {
            image.pixels.iter().any(|p| {
                // Same hue at any depth: all three channels are dimmed alike.
                let light = f32::from(p.r()) / f32::from(r);
                light > 0.3 && [(p.g(), g), (p.b(), b)].iter().all(|&(got, full)| (f32::from(got) - f32::from(full) * light).abs() < 3.0)
            })
        };
        for gas in Gas::ALL {
            assert!(has(color(gas)), "no {} in the picture", name(gas));
        }
        let lone = paint(&air, false);
        assert_ne!(image[(WIDTH - 1, 0)], lone[(WIDTH - 1, 0)], "open air has no second skin");
        assert_eq!(image[(0, 0)], lone[(0, 0)]);
    }
}
