//! Rich 2D Technical Inspector Schematics painted via `egui::Painter` (Issue #52 Phase 4, US #36):
//! 1. **Person Tab:** Interactive 2D 8-compartment anatomical diagram (`SkinZone` temps, wounds,
//!    worn garment layers, tissue pools, gut fill, blood O2, 32-bit epitope memory), live 8-channel
//!    homeostatic drive bars, Active-Inference surprise sparkline, and CPC phonetic lexicon table.
//! 2. **Object Tab:** Exploded 2D mechanical & circuit blueprint (scaled `PhysicalPart` projections,
//!    bevel/edge-radius callouts, cavity liquid fill, `PhysicalJoint` links), 24-element composition
//!    bars, Port-Hamiltonian energy/MNA voltage readouts, and enlarged `16×16` `SurfaceMarkGrid` canvas.
//! 3. **Patch Tab:** Vertical 2D 6-strata geological & atmospheric cross-section (`AirColumn` down
//!    to `Bedrock`) with water table, ore veins, soil organics/microbes, and gas partial pressures.

use crate::render::matter_rgb;
use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};
use soc_core::SkinZone;
use soc_matter::{Element, MaterialTable, MatterSample};
use soc_objects::{AssemblyInstance, JointDof, ShapePrimitive};
use soc_sim::{HumanAgent, Simulation};

fn c32(rgb: [u8; 3]) -> Color32 {
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}

fn zone_fill_color(temp_k: f32, wound: f32) -> Color32 {
    if wound > 0.12 {
        let t = wound.clamp(0.0, 1.0);
        Color32::from_rgb(
            (180.0 + 70.0 * t) as u8,
            (92.0 - 55.0 * t) as u8,
            (72.0 - 40.0 * t) as u8,
        )
    } else if temp_k < 304.0 {
        let cold = ((304.0 - temp_k) / 14.0).clamp(0.0, 1.0);
        Color32::from_rgb(
            (142.0 - 70.0 * cold) as u8,
            (186.0 - 20.0 * cold) as u8,
            (196.0 + 54.0 * cold) as u8,
        )
    } else if temp_k > 312.0 {
        let hot = ((temp_k - 312.0) / 8.0).clamp(0.0, 1.0);
        Color32::from_rgb(240, (172.0 - 95.0 * hot) as u8, 68)
    } else {
        Color32::from_rgb(108, 178, 134) // healthy warm normothermic green
    }
}

fn draw_bar(ui: &mut egui::Ui, label: &str, frac: f32, value_text: &str, col: Color32) {
    let f = frac.clamp(0.0, 1.0);
    ui.horizontal(|ui| {
        ui.add_sized([112.0, 15.0], egui::Label::new(egui::RichText::new(label).size(11.0)));
        let (rect, _) = ui.allocate_exact_size(Vec2::new(108.0, 11.0), egui::Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, 2.0, Color32::from_rgb(30, 34, 40));
        let fill_rect = Rect::from_min_size(rect.min, Vec2::new(rect.width() * f, rect.height()));
        p.rect_filled(fill_rect, 2.0, col);
        p.rect_stroke(rect, 2.0, Stroke::new(1.0_f32, Color32::from_rgb(64, 70, 82)), egui::StrokeKind::Inside);
        ui.label(egui::RichText::new(value_text).size(10.5).monospace());
    });
}

// =================================================================================================
// 1. Person Tab — 8-Compartment Anatomical Diagram, Drive Bars, Surprise Sparkline & CPC Lexicon
// =================================================================================================

pub fn draw_person_schematic(ui: &mut egui::Ui, sim: &Simulation, h: &HumanAgent) {
    ui.label(
        egui::RichText::new(format!(
            "Agent #{} (Band #{}, {:?}) | Gen {} | Age {:.1} yr | {}",
            h.id.raw(),
            h.band_id + 1,
            h.sex,
            h.generation,
            h.age_days / 365.0,
            if h.alive { "Alive" } else { "Deceased" }
        ))
        .strong(),
    );

    // Interactive 2D 8-Compartment Anatomical Diagram
    let (rect, _) = ui.allocate_exact_size(Vec2::new(306.0, 206.0), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 5.0, Color32::from_rgb(20, 24, 30));
    p.rect_stroke(rect, 5.0, Stroke::new(1.0_f32, Color32::from_rgb(56, 66, 82)), egui::StrokeKind::Inside);

    // Subtle schematic crosshair grid
    for k in 1..6 {
        let gx = rect.left() + (rect.width() * (k as f32) / 6.0);
        p.line_segment([Pos2::new(gx, rect.top() + 4.0), Pos2::new(gx, rect.bottom() - 4.0)], Stroke::new(0.5_f32, Color32::from_rgb(30, 36, 46)));
    }
    for k in 1..5 {
        let gy = rect.top() + (rect.height() * (k as f32) / 5.0);
        p.line_segment([Pos2::new(rect.left() + 4.0, gy), Pos2::new(rect.right() - 4.0, gy)], Stroke::new(0.5_f32, Color32::from_rgb(30, 36, 46)));
    }

    let cx = rect.left() + 92.0;
    let top = rect.top() + 14.0;

    let worn_stroke = |zone: SkinZone| -> Stroke {
        let sz = h.anatomy.skin_zone(zone);
        if let Some(aid) = sz.worn_assembly
            && let Some(asm) = sim.assemblies.iter().find(|a| a.instance_id == aid)
            && let Some(p0) = asm.parts.first()
        {
            Stroke::new(3.0_f32, c32(matter_rgb(&p0.matter)))
        } else {
            Stroke::new(1.2_f32, Color32::from_rgb(192, 202, 214))
        }
    };

    // 1. HeadSenses + SkinZone::Head
    let head_z = h.anatomy.skin_zone(SkinZone::Head);
    let head_c = Pos2::new(cx, top + 18.0);
    p.circle_filled(head_c, 15.0, zone_fill_color(h.anatomy.head_senses.temp_k, 1.0 - h.anatomy.head_senses.integrity_0_1));
    p.circle_stroke(head_c, 15.0, worn_stroke(SkinZone::Head));

    // 2. TorsoOrgans + Gut + SkinZone::Torso
    let torso_z = h.anatomy.skin_zone(SkinZone::Torso);
    let torso_rect = Rect::from_min_size(Pos2::new(cx - 22.0, top + 38.0), Vec2::new(44.0, 64.0));
    p.rect_filled(torso_rect, 6.0, zone_fill_color(h.anatomy.torso_organs.temp_k, 1.0 - h.anatomy.torso_organs.organ_function_0_1));
    p.rect_stroke(torso_rect, 6.0, worn_stroke(SkinZone::Torso), egui::StrokeKind::Outside);

    // Gut inner chamber inside lower torso
    let gut_rect = Rect::from_min_size(Pos2::new(cx - 14.0, top + 68.0), Vec2::new(28.0, 26.0));
    p.rect_filled(gut_rect, 4.0, Color32::from_rgb(38, 44, 52));
    let gut_fill = (h.anatomy.gut.contents_kg / 3.0).clamp(0.0, 1.0);
    let gut_inner = Rect::from_min_size(
        Pos2::new(gut_rect.left() + 2.0, gut_rect.bottom() - 2.0 - (gut_rect.height() - 4.0) * gut_fill),
        Vec2::new(gut_rect.width() - 4.0, (gut_rect.height() - 4.0) * gut_fill),
    );
    p.rect_filled(gut_inner, 2.0, Color32::from_rgb(218, 174, 72));
    p.text(
        Pos2::new(cx, top + 53.0),
        egui::Align2::CENTER_CENTER,
        format!("O2 {:.0}%", h.anatomy.circulatory_immune.blood_o2_0_1 * 100.0),
        egui::FontId::monospace(9.0),
        Color32::from_rgb(20, 24, 28),
    );

    // 3. Left & Right Manipulators + SkinZone::Arms
    let l_arm = Rect::from_min_size(Pos2::new(cx - 42.0, top + 40.0), Vec2::new(15.0, 58.0));
    let r_arm = Rect::from_min_size(Pos2::new(cx + 27.0, top + 40.0), Vec2::new(15.0, 58.0));
    p.rect_filled(l_arm, 5.0, zone_fill_color(h.anatomy.skin_zone(SkinZone::Arms).temp_k, h.anatomy.left_manipulator.wound_0_1));
    p.rect_filled(r_arm, 5.0, zone_fill_color(h.anatomy.skin_zone(SkinZone::Arms).temp_k, h.anatomy.right_manipulator.wound_0_1));
    p.rect_stroke(l_arm, 5.0, worn_stroke(SkinZone::Arms), egui::StrokeKind::Outside);
    p.rect_stroke(r_arm, 5.0, worn_stroke(SkinZone::Arms), egui::StrokeKind::Outside);

    // 4. LegsLocomotion + Feet + SkinZone::Legs / Feet
    let leg_col = zone_fill_color(h.anatomy.skin_zone(SkinZone::Legs).temp_k, h.anatomy.legs_locomotion.wound_0_1);
    let l_leg = Rect::from_min_size(Pos2::new(cx - 20.0, top + 106.0), Vec2::new(16.0, 58.0));
    let r_leg = Rect::from_min_size(Pos2::new(cx + 4.0, top + 106.0), Vec2::new(16.0, 58.0));
    p.rect_filled(l_leg, 4.0, leg_col);
    p.rect_filled(r_leg, 4.0, leg_col);
    p.rect_stroke(l_leg, 4.0, worn_stroke(SkinZone::Legs), egui::StrokeKind::Outside);
    p.rect_stroke(r_leg, 4.0, worn_stroke(SkinZone::Legs), egui::StrokeKind::Outside);

    let foot_col = zone_fill_color(h.anatomy.skin_zone(SkinZone::Feet).temp_k, h.anatomy.skin_zone(SkinZone::Feet).wound_0_1);
    let l_foot = Rect::from_min_size(Pos2::new(cx - 24.0, top + 166.0), Vec2::new(20.0, 10.0));
    let r_foot = Rect::from_min_size(Pos2::new(cx + 4.0, top + 166.0), Vec2::new(20.0, 10.0));
    p.rect_filled(l_foot, 3.0, foot_col);
    p.rect_filled(r_foot, 3.0, foot_col);
    p.rect_stroke(l_foot, 3.0, worn_stroke(SkinZone::Feet), egui::StrokeKind::Outside);
    p.rect_stroke(r_foot, 3.0, worn_stroke(SkinZone::Feet), egui::StrokeKind::Outside);

    // Right-hand side callout legend inside schematic frame
    let rx = rect.left() + 144.0;
    let mut ly = rect.top() + 14.0;
    let font = egui::FontId::monospace(9.4);
    let (cov_r, cov_f, _, _) = h.anatomy.effective_skin_protection();
    let callouts = [
        format!("Head:  {:.1}K (R={:.2})", head_z.temp_k, head_z.cover_r_m2k_w),
        format!("Core:  {:.1}K Org {:.0}%", h.anatomy.torso_organs.temp_k, h.anatomy.torso_organs.organ_function_0_1 * 100.0),
        format!("Torso: R={:.2} Cov {:.0}%", torso_z.cover_r_m2k_w, cov_f * 100.0),
        format!("L-Arm: Grip {:.0}%", h.anatomy.left_manipulator.grip_force_scale() * 100.0),
        format!("R-Arm: Grip {:.0}%", h.anatomy.right_manipulator.grip_force_scale() * 100.0),
        format!("Legs:  Spd  {:.0}%", h.anatomy.locomotion_speed_scale() * 100.0),
        format!("Gut:   {:.2} kg", h.anatomy.gut.contents_kg),
        format!("Cover: R={cov_r:.2}"),
        format!("AbMem: {} ep / {} inf", h.anatomy.circulatory_immune.epitope_memory.len(), h.anatomy.circulatory_immune.active_infections.len()),
        format!("Lean:{:.1} Fat:{:.1}kg", h.anatomy.torso_organs.lean_protein_kg, h.anatomy.torso_organs.adipose_lipid_kg),
        format!("Glyc:{:.2} Bone:{:.1}kg", h.anatomy.torso_organs.glycogen_kg, h.anatomy.torso_organs.bone_mineral_kg),
    ];
    for line in callouts {
        p.text(Pos2::new(rx, ly), egui::Align2::LEFT_TOP, line, font.clone(), Color32::from_rgb(206, 216, 228));
        ly += 16.5;
    }

    ui.add_space(4.0);
    ui.label(egui::RichText::new("8-Channel Interoceptive Drives").strong().size(12.0));
    let i = &h.intero;
    draw_bar(ui, "Energy Deficit", i.energy_deficit, &format!("{:.0}%", i.energy_deficit * 100.0), Color32::from_rgb(232, 166, 62));
    draw_bar(ui, "Hydration Deficit", i.hydration_deficit, &format!("{:.0}%", i.hydration_deficit * 100.0), Color32::from_rgb(72, 168, 238));
    draw_bar(ui, "Thermal Cold", i.thermal_cold_error, &format!("{:.0}%", i.thermal_cold_error * 100.0), Color32::from_rgb(104, 198, 248));
    draw_bar(ui, "Thermal Heat", i.thermal_heat_error, &format!("{:.0}%", i.thermal_heat_error * 100.0), Color32::from_rgb(242, 98, 56));
    draw_bar(ui, "Nociception Pain", i.nociceptive_pain, &format!("{:.0}%", i.nociceptive_pain * 100.0), Color32::from_rgb(232, 62, 74));
    draw_bar(ui, "Fatigue", i.fatigue, &format!("{:.0}%", i.fatigue * 100.0), Color32::from_rgb(186, 134, 224));
    draw_bar(ui, "O2 Stress", i.oxygen_stress, &format!("{:.0}%", i.oxygen_stress * 100.0), Color32::from_rgb(220, 82, 148));
    draw_bar(ui, "Social Affiliation", i.social_affiliation_drive, &format!("{:.0}%", i.social_affiliation_drive * 100.0), Color32::from_rgb(98, 212, 148));
    draw_bar(ui, "Surplus Margin", i.surplus_margin, &format!("{:.0}%", i.surplus_margin * 100.0), Color32::from_rgb(112, 224, 182));

    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(format!(
            "Active-Inference Surprise Trace | {:?} | {}",
            h.mind.last_layer,
            h.mind.last_motor.label()
        ))
        .strong()
        .size(11.5),
    );
    let (srect, _) = ui.allocate_exact_size(Vec2::new(306.0, 52.0), egui::Sense::hover());
    let sp = ui.painter_at(srect);
    sp.rect_filled(srect, 4.0, Color32::from_rgb(22, 26, 32));
    sp.rect_stroke(srect, 4.0, Stroke::new(1.0_f32, Color32::from_rgb(56, 66, 82)), egui::StrokeKind::Inside);
    let trace = &h.mind.surprise_trace;
    let n = trace.len();
    let max_v = trace.iter().copied().fold(0.35f32, f32::max);
    let cur = usize::from(h.mind.surprise_cursor) % n;
    let mut pts = Vec::with_capacity(n);
    for k in 0..n {
        let val = trace[(cur + k) % n];
        let x = srect.left() + 6.0 + (srect.width() - 12.0) * (k as f32 / (n - 1).max(1) as f32);
        let y = srect.bottom() - 6.0 - (srect.height() - 12.0) * (val / max_v).clamp(0.0, 1.0);
        pts.push(Pos2::new(x, y));
    }
    if pts.len() >= 2 {
        sp.add(egui::Shape::line(pts, Stroke::new(1.8_f32, Color32::from_rgb(96, 218, 246))));
    }
    sp.text(
        Pos2::new(srect.right() - 6.0, srect.top() + 4.0),
        egui::Align2::RIGHT_TOP,
        format!("err={:.3} | links={} | habits={}", h.mind.last_surprise, h.mind.world_model.active_learned_links(), h.mind.fast_net.habits.len()),
        egui::FontId::monospace(9.5),
        Color32::from_rgb(186, 206, 224),
    );

    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(format!(
            "Learned CPC Phonetic Lexicon ({} clusters, {} shared — zero English)",
            h.mind.cpc.prototypes.len(),
            h.mind.cpc.shared_prototype_count()
        ))
        .strong()
        .size(11.5),
    );
    if h.mind.cpc.prototypes.is_empty() {
        ui.label(egui::RichText::new("  (No acoustic CPC clusters grounded yet — emerges via EmitAcoustic)").weak().size(11.0));
    } else {
        egui::Grid::new("cpc_lexicon_grid").striped(true).show(ui, |ui| {
            ui.label(egui::RichText::new("Token").strong().size(10.5));
            ui.label(egui::RichText::new("Align").strong().size(10.5));
            ui.label(egui::RichText::new("Uses").strong().size(10.5));
            ui.end_row();
            for proto in h.mind.cpc.prototypes.iter().take(10) {
                ui.label(egui::RichText::new(format!("/{}/", proto.phonetic_label())).monospace().color(Color32::from_rgb(138, 228, 252)));
                ui.label(egui::RichText::new(format!("{:.0}%", proto.alignment_0_1 * 100.0)).monospace());
                ui.label(egui::RichText::new(format!("{}", proto.usage)).monospace());
                ui.end_row();
            }
        });
    }
}

// =================================================================================================
// 2. Object Tab — Exploded 2D Blueprint, 24-Element Composition, Port-Hamiltonian & 16×16 Glyphs
// =================================================================================================

pub fn draw_object_schematic(ui: &mut egui::Ui, a: &AssemblyInstance, table: &MaterialTable, show_dev_names: bool) {
    ui.label(
        egui::RichText::new(format!("Assembly #{} — {}", a.instance_id.raw(), soc_objects::describe_assembly(a, table)))
            .strong(),
    );
    ui.label(
        egui::RichText::new(format!(
            "Parts: {} | Joints: {} | Mass: {:.3} kg | Strokes: {}",
            a.parts.len(),
            a.joints.len(),
            a.total_mass_kg(),
            a.surface_marks.as_ref().map_or(0, |m| m.stroke_count)
        ))
        .size(11.0),
    );

    // Exploded 2D Mechanical & Circuit Blueprint Frame
    let (rect, _) = ui.allocate_exact_size(Vec2::new(306.0, 158.0), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 5.0, Color32::from_rgb(16, 30, 48)); // classic blueprint navy!
    p.rect_stroke(rect, 5.0, Stroke::new(1.2_f32, Color32::from_rgb(76, 134, 198)), egui::StrokeKind::Inside);

    // Blueprint drafting grid
    let step = 18.0;
    let mut gx = rect.left() + step;
    while gx < rect.right() {
        p.line_segment([Pos2::new(gx, rect.top()), Pos2::new(gx, rect.bottom())], Stroke::new(0.5_f32, Color32::from_rgb(26, 48, 76)));
        gx += step;
    }
    let mut gy = rect.top() + step;
    while gy < rect.bottom() {
        p.line_segment([Pos2::new(rect.left(), gy), Pos2::new(rect.right(), gy)], Stroke::new(0.5_f32, Color32::from_rgb(26, 48, 76)));
        gy += step;
    }

    // Compute exploded 2D positions for each PhysicalPart
    let n_parts = a.parts.len().min(8);
    let mut centers = Vec::with_capacity(n_parts);
    let center = rect.center();
    for (k, part) in a.parts.iter().take(n_parts).enumerate() {
        let (dx, dy) = if n_parts == 1 {
            (0.0, 0.0)
        } else {
            let ang = (k as f32) * std::f32::consts::TAU / (n_parts as f32) - std::f32::consts::FRAC_PI_2;
            let rad = 44.0f32;
            let ox = part.geom.local_offset_m[0].clamp(-1.0, 1.0) * 32.0;
            let oy = part.geom.local_offset_m[1].clamp(-1.0, 1.0) * 26.0;
            if ox.abs() + oy.abs() > 4.0 { (ox, oy) } else { (ang.cos() * rad, ang.sin() * rad * 0.72) }
        };
        centers.push(Pos2::new(center.x + dx, center.y + dy));
    }

    // Draw PhysicalJoint links & MNA electrical / mechanical lines first!
    for j in &a.joints {
        let ai = usize::from(j.part_a_idx);
        let bi = usize::from(j.part_b_idx);
        if ai < centers.len() && bi < centers.len() {
            let energized = a.parts[ai].node_voltage_v.abs() > 0.05 || a.parts[bi].node_voltage_v.abs() > 0.05;
            let jcol = if energized {
                Color32::from_rgb(94, 240, 255)
            } else if matches!(j.dof, JointDof::Revolute { .. }) {
                Color32::from_rgb(252, 204, 88)
            } else {
                Color32::from_rgb(164, 206, 244)
            };
            p.line_segment([centers[ai], centers[bi]], Stroke::new(1.5 + j.tightness_0_1 * 1.5, jcol));
        }
    }

    // Draw scaled 2D projections of every PhysicalPart
    for (k, part) in a.parts.iter().take(n_parts).enumerate() {
        let c = centers[k];
        let mcol = c32(matter_rgb(&part.matter));
        let outline = Stroke::new(1.4_f32, Color32::from_rgb(210, 232, 255));
        let w_px = (part.geom.length_m * 48.0).clamp(16.0, 72.0);
        let h_px = (part.geom.width_m * 48.0).clamp(12.0, 42.0);
        if part.geom.shape == ShapePrimitive::Shell || part.geom.hollow_vol_m3 > 5e-4 {
            let r = (w_px.max(h_px) * 0.42).clamp(12.0, 28.0);
            p.circle_filled(c, r, mcol);
            p.circle_filled(c, r * 0.65, Color32::from_rgb(20, 34, 52));
            let fill = (part.free_liquid_kg() / part.liquid_capacity_kg().max(1e-6)).clamp(0.0, 1.0) as f32;
            if fill > 0.02 {
                p.circle_filled(c, r * (0.25 + 0.36 * fill), Color32::from_rgb(66, 178, 240));
            }
            p.circle_stroke(c, r, outline);
        } else if part.geom.edge_radius_um < 50.0 {
            let tri = vec![
                Pos2::new(c.x + w_px * 0.55, c.y),
                Pos2::new(c.x - w_px * 0.45, c.y - h_px * 0.45),
                Pos2::new(c.x - w_px * 0.45, c.y + h_px * 0.45),
            ];
            p.add(egui::Shape::convex_polygon(tri, mcol, outline));
        } else {
            let r = Rect::from_center_size(c, Vec2::new(w_px, h_px));
            p.rect_filled(r, 2.0, mcol);
            p.rect_stroke(r, 2.0, outline, egui::StrokeKind::Inside);
        }
        p.text(
            Pos2::new(c.x, c.y - h_px * 0.5 - 8.0),
            egui::Align2::CENTER_CENTER,
            format!("P{k} {:.0}um", part.geom.edge_radius_um),
            egui::FontId::monospace(8.8),
            Color32::from_rgb(218, 236, 255),
        );
    }

    // Corner blueprint telemetry stamp
    if let Some(p0) = a.primary_part() {
        p.text(
            Pos2::new(rect.left() + 6.0, rect.bottom() - 5.0),
            egui::Align2::LEFT_BOTTOM,
            format!(
                "T={:.1}K | E_th={:.0}J | V={:.2}V | w={:.1}rad/s",
                p0.temp_k, p0.heat_j, p0.node_voltage_v, p0.angular_vel_rad_s
            ),
            egui::FontId::monospace(9.0),
            Color32::from_rgb(168, 214, 252),
        );
    }

    // Cavity / Port-Hamiltonian Summary
    if let Some(cav) = &a.cavity {
        ui.label(
            egui::RichText::new(format!(
                "3D Flood-Fill Cavity: vol={:.2} m3 | R={:.2} | roof={:.0}% | walls={:.0}% | liq={:.2} L",
                cav.interior_vol_m3,
                cav.insulation_r,
                cav.overhead_cover_0_1 * 100.0,
                cav.lateral_enclosure_0_1 * 100.0,
                cav.liquid_capacity_m3 * 1000.0
            ))
            .size(10.8),
        );
    }
    if let Some(p0) = a.primary_part() {
        if show_dev_names {
            ui.label(egui::RichText::new(format!("[DEV] {}", soc_matter::describe_material_props(&p0.props()))).size(10.5));
        }
        // Top elemental bars from the 24-element conserved `MatterSample`!
        ui.add_space(4.0);
        ui.label(egui::RichText::new("24-Element Conserved Composition").strong().size(11.5));
        draw_element_bars(ui, &p0.matter);
    }

    // Live 16×16 SurfaceMarkGrid Glyph Canvas!
    ui.add_space(4.0);
    ui.label(egui::RichText::new("16×16 Physical SurfaceMarkGrid (Grooves & Pigment)").strong().size(11.5));
    let (mrect, _) = ui.allocate_exact_size(Vec2::new(112.0, 112.0), egui::Sense::hover());
    let mp = ui.painter_at(mrect);
    let slab_col = a.primary_part().map_or([128, 124, 116], |p0| matter_rgb(&p0.matter));
    mp.rect_filled(mrect, 3.0, c32(slab_col));
    if let Some(marks) = &a.surface_marks {
        let cell = mrect.width() / 16.0;
        for gy in 0..16usize {
            for gx in 0..16usize {
                let i = gy * 16 + gx;
                let g = marks.grooves_i8[i];
                let pig = marks.pigment_u8[i];
                if g.unsigned_abs() > 4 || pig > 4 {
                    let cr = Rect::from_min_size(
                        Pos2::new(mrect.left() + (gx as f32) * cell, mrect.top() + (gy as f32) * cell),
                        Vec2::new(cell, cell),
                    );
                    if g.unsigned_abs() > 4 {
                        let depth = (f32::from(g.unsigned_abs()) / 127.0).clamp(0.0, 1.0);
                        let gcol = Color32::from_rgb(
                            (f32::from(slab_col[0]) * (1.0 - 0.65 * depth)) as u8,
                            (f32::from(slab_col[1]) * (1.0 - 0.65 * depth)) as u8,
                            (f32::from(slab_col[2]) * (1.0 - 0.65 * depth)) as u8,
                        );
                        mp.rect_filled(cr, 0.0, gcol);
                    }
                    if pig > 4 {
                        let pa = (f32::from(pig) / 255.0).clamp(0.0, 1.0);
                        let pcol = Color32::from_rgba_unmultiplied(
                            marks.pigment_rgb[0],
                            marks.pigment_rgb[1],
                            marks.pigment_rgb[2],
                            (pa * 245.0) as u8,
                        );
                        mp.rect_filled(cr, 0.0, pcol);
                    }
                }
            }
        }
        ui.label(
            egui::RichText::new(format!(
                "Strokes: {} | Last Author: #{} | Tick: {}",
                marks.stroke_count,
                marks.last_author_id.map_or(0, |id| id.raw()),
                marks.created_tick
            ))
            .size(10.5),
        );
    } else {
        mp.text(
            mrect.center(),
            egui::Align2::CENTER_CENTER,
            "Unmarked\nSurface",
            egui::FontId::monospace(10.0),
            Color32::from_rgb(34, 34, 38),
        );
    }
    mp.rect_stroke(mrect, 3.0, Stroke::new(1.0_f32, Color32::from_rgb(186, 198, 214)), egui::StrokeKind::Inside);
}

fn draw_element_bars(ui: &mut egui::Ui, m: &MatterSample) {
    let total = m.total_kg().max(1e-9);
    let mut ranked: Vec<(Element, f64)> = Element::ALL
        .iter()
        .copied()
        .map(|el| (el, m.elem_kg[el as usize] / total))
        .filter(|(_, f)| *f > 0.004)
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (el, frac) in ranked.into_iter().take(6) {
        let col = match el {
            Element::C => Color32::from_rgb(108, 114, 126),
            Element::O => Color32::from_rgb(86, 178, 236),
            Element::H => Color32::from_rgb(154, 214, 246),
            Element::Si => Color32::from_rgb(198, 178, 126),
            Element::Fe => Color32::from_rgb(192, 102, 76),
            Element::Cu => Color32::from_rgb(218, 134, 82),
            Element::N => Color32::from_rgb(122, 206, 136),
            _ => Color32::from_rgb(166, 152, 210),
        };
        draw_bar(ui, &format!("{el:?}"), frac as f32, &format!("{:.1}%", frac * 100.0), col);
    }
}

// =================================================================================================
// 3. Patch Tab — 2D Vertical 6-Strata Geological & Atmospheric Cross-Section Column
// =================================================================================================

pub fn draw_patch_cross_section(
    ui: &mut egui::Ui,
    sim: &Simulation,
    gx: u16,
    gy: u16,
    table: &MaterialTable,
    show_dev_names: bool,
) {
    let patch = &sim.region.patches[sim.region.patch_index(gx, gy)];
    ui.label(
        egui::RichText::new(format!(
            "Patch ({gx}, {gy}) — Elev {:.1} m | Air {:.1} K | {:.1} kPa",
            patch.ground.elevation_m,
            patch.air.temp_k,
            patch.air.pressure_pa / 1000.0
        ))
        .strong(),
    );

    let (rect, _) = ui.allocate_exact_size(Vec2::new(306.0, 236.0), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 5.0, Color32::from_rgb(18, 22, 28));

    let x0 = rect.left() + 6.0;
    let w = rect.width() - 12.0;
    let mut y = rect.top() + 6.0;

    // Stratum 5: AirColumn (52 px)
    let air_h = 52.0;
    let air_r = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(w, air_h));
    let sky_c = if patch.air.smoke_kg > 0.05 {
        Color32::from_rgb(86, 78, 76)
    } else if patch.sunlight_w_m2 > 120.0 {
        Color32::from_rgb(66, 124, 184)
    } else {
        Color32::from_rgb(28, 44, 74)
    };
    p.rect_filled(air_r, 3.0, sky_c);
    let gas_tot = patch.air.gas_kg().max(1e-6);
    p.text(
        Pos2::new(x0 + 6.0, y + 5.0),
        egui::Align2::LEFT_TOP,
        format!(
            "5. AirColumn | O2 {:.1}% CO2 {:.2}% H2O {:.1}%",
            patch.air.o2_kg / gas_tot * 100.0,
            patch.air.co2_kg / gas_tot * 100.0,
            patch.air.water_vapor_kg / gas_tot * 100.0
        ),
        egui::FontId::monospace(9.2),
        Color32::WHITE,
    );
    p.text(
        Pos2::new(x0 + 6.0, y + 20.0),
        egui::Align2::LEFT_TOP,
        format!(
            "Wind {:.1} m/s | Rain {:.1} | Snow {:.1} | Smoke {:.2}kg",
            patch.air.wind_speed_m_s(),
            patch.air.rain_mm_hr,
            patch.air.snow_mm_hr,
            patch.air.smoke_kg
        ),
        egui::FontId::monospace(9.0),
        Color32::from_rgb(228, 240, 252),
    );
    if patch.active_fire_temp_k > 400.0 {
        p.text(
            Pos2::new(x0 + 6.0, y + 35.0),
            egui::Align2::LEFT_TOP,
            format!("ACTIVE FIRE {:.0} K | Draft {:.1} m/s", patch.active_fire_temp_k, patch.forced_airflow_m_s),
            egui::FontId::monospace(9.2),
            Color32::from_rgb(255, 212, 86),
        );
    }
    y += air_h + 3.0;

    // Stratum 4: SurfaceWaterAndSnow (32 px)
    let surf_h = 32.0;
    let surf_r = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(w, surf_h));
    let surf_c = if patch.ground.snowpack_kg > 10.0 {
        Color32::from_rgb(206, 224, 240)
    } else if patch.ground.total_water_kg() > 10.0 {
        Color32::from_rgb(36, 114, 178)
    } else {
        Color32::from_rgb(56, 74, 62)
    };
    p.rect_filled(surf_r, 2.0, surf_c);
    let txt_dark = patch.ground.snowpack_kg > 10.0;
    p.text(
        Pos2::new(x0 + 6.0, y + 4.0),
        egui::Align2::LEFT_TOP,
        format!(
            "4. Surface | Flw {:.1}t Stnd {:.1}t Snw {:.1}t",
            patch.ground.flowing_water_kg / 1000.0,
            patch.ground.standing_water_kg / 1000.0,
            patch.ground.snowpack_kg / 1000.0
        ),
        egui::FontId::monospace(8.8),
        if txt_dark { Color32::from_rgb(22, 28, 36) } else { Color32::WHITE },
    );
    p.text(
        Pos2::new(x0 + 6.0, y + 17.0),
        egui::Align2::LEFT_TOP,
        format!(
            "Discharge {:.2} m3/s | Microbes {:.2} | Dam {:.2}m",
            patch.ground.discharge_m3_s, patch.ground.water_microbes.load_0_1, patch.ground.obstruction_m
        ),
        egui::FontId::monospace(8.8),
        if txt_dark { Color32::from_rgb(36, 44, 56) } else { Color32::from_rgb(212, 236, 255) },
    );
    y += surf_h + 3.0;

    // Stratum 3: Topsoil (36 px)
    let top_h = 36.0;
    let top_r = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(w, top_h));
    let fert = patch.ground.soil_fertility_0_1.clamp(0.0, 1.0);
    p.rect_filled(top_r, 2.0, Color32::from_rgb((118.0 - 46.0 * fert) as u8, (88.0 - 18.0 * fert) as u8, 52));
    p.text(
        Pos2::new(x0 + 6.0, y + 4.0),
        egui::Align2::LEFT_TOP,
        format!(
            "3. Topsoil | Moist {:.0}% | Fert {:.0}% | Org {:.0}kg",
            patch.ground.soil_moisture_0_1 * 100.0,
            fert * 100.0,
            patch.ground.soil_organic_kg
        ),
        egui::FontId::monospace(9.0),
        Color32::from_rgb(246, 238, 224),
    );
    p.text(
        Pos2::new(x0 + 6.0, y + 19.0),
        egui::Align2::LEFT_TOP,
        format!("Soil Water {:.0}kg | Sediment {:.0}kg", patch.ground.soil_water_kg, patch.ground.sediment_kg),
        egui::FontId::monospace(8.8),
        Color32::from_rgb(214, 206, 192),
    );
    y += top_h + 3.0;

    // Stratum 2: Subsoil (30 px)
    let sub_h = 30.0;
    let sub_r = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(w, sub_h));
    p.rect_filled(sub_r, 2.0, Color32::from_rgb(138, 102, 68));
    p.text(
        Pos2::new(x0 + 6.0, y + 7.0),
        egui::Align2::LEFT_TOP,
        format!("2. Subsoil | Perm {:.1e} m/s | {:.0} t", patch.ground.permeability_m_s, patch.ground.subsoil_kg / 1000.0),
        egui::FontId::monospace(9.0),
        Color32::from_rgb(252, 244, 232),
    );
    y += sub_h + 3.0;

    // Stratum 1: DeepVeinAndAquifer (36 px)
    let deep_h = 36.0;
    let deep_r = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(w, deep_h));
    let ore_c = match patch.ground.deep_ore_mat_id {
        61 => Color32::from_rgb(48, 146, 112),
        63 | 64 => Color32::from_rgb(144, 68, 54),
        57 => Color32::from_rgb(44, 46, 54),
        73 => Color32::from_rgb(192, 198, 212),
        _ => Color32::from_rgb(86, 84, 88),
    };
    p.rect_filled(deep_r, 2.0, ore_c);
    // Blue aquifer water table strip along bottom of DeepVeinAndAquifer!
    let aq_frac = (patch.ground.aquifer_water_kg / (250.0 * sim.region.patch_size_m * sim.region.patch_size_m)).clamp(0.0, 1.0) as f32;
    let aq_r = Rect::from_min_size(Pos2::new(x0, y + deep_h - 8.0), Vec2::new(w * aq_frac, 8.0));
    p.rect_filled(aq_r, 1.0, Color32::from_rgb(56, 148, 224));
    p.text(
        Pos2::new(x0 + 6.0, y + 4.0),
        egui::Align2::LEFT_TOP,
        format!(
            "1. DeepVein & Aquifer | Ore {:.0}t | Aq {:.0}kg",
            patch.ground.deep_ore_mass_kg / 1000.0,
            patch.ground.aquifer_water_kg
        ),
        egui::FontId::monospace(8.8),
        Color32::WHITE,
    );
    y += deep_h + 3.0;

    // Stratum 0: Bedrock (26 px)
    let bed_h = 26.0;
    let bed_r = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(w, bed_h));
    p.rect_filled(bed_r, 2.0, Color32::from_rgb(62, 62, 68));
    p.text(
        Pos2::new(x0 + 6.0, y + 6.0),
        egui::Align2::LEFT_TOP,
        format!("0. Bedrock | Elev {:.1} m | {:.0} t", patch.ground.elevation_m, patch.ground.bedrock_kg / 1000.0),
        egui::FontId::monospace(9.0),
        Color32::from_rgb(218, 222, 230),
    );

    p.rect_stroke(rect, 5.0, Stroke::new(1.0_f32, Color32::from_rgb(64, 74, 88)), egui::StrokeKind::Inside);

    if show_dev_names {
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(format!(
                "[DEV] Surface: {} | Subsoil: {} | Ore: {} | Bedrock: {}",
                table.get(patch.ground.surface_mat_id).dev_name,
                table.get(patch.ground.subsoil_mat_id).dev_name,
                table.get(patch.ground.deep_ore_mat_id).dev_name,
                table.get(patch.ground.bedrock_mat_id).dev_name
            ))
            .size(10.5),
        );
    }
}
