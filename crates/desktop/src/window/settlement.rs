//! Settlement construction, ward and fact panels.

use egui::RichText;
use society_sim::BuildingKind;

use super::App;

impl App {
    pub(super) fn draw_buildings(&self, ui: &mut egui::Ui) {
        let Some(s) = &self.snapshot else {
            return;
        };
        ui.heading(format!("Buildings · {} completed", s.completed_buildings));
        for district in &s.places {
            let kind = BuildingKind::for_district(district.place);
            let completed = district.completed_buildings;
            let site = district.site.as_ref();
            let label = format!(
                "{} · {} · {completed} completed",
                district.place.title(),
                kind.label()
            );
            let label = if let Some(site) = site {
                format!(
                    "{label} · under construction {}/{}",
                    site.work_done,
                    kind.work_required()
                )
            } else {
                label
            };
            if completed == 0 && site.is_none() {
                ui.label(label);
                continue;
            }
            egui::CollapsingHeader::new(label)
                .id_salt(("construction", district.place.id()))
                .show(ui, |ui| {
                    let Ok(w) = self.state.world.try_lock() else {
                        ui.label("Waiting for the current turn to finish.");
                        return;
                    };
                    let plots = w.buildings.at(district.place);
                    egui::ScrollArea::vertical().max_height(240.0).show_rows(
                        ui,
                        ui.text_style_height(&egui::TextStyle::Body),
                        plots.len(),
                        |ui, range| {
                            for building in &plots[range] {
                                if let Some(turn) = building.completed_turn {
                                    ui.label(format!(
                                        "{} {} · completed on turn {turn}",
                                        kind.label(),
                                        building.plot
                                    ));
                                } else {
                                    ui.label(format!(
                                        "{} {} · {}/{} timber",
                                        kind.label(),
                                        building.plot,
                                        building.work_done,
                                        kind.work_required()
                                    ));
                                }
                            }
                        },
                    );
                });
        }
        ui.add_space(8.0);
    }

    pub(super) fn draw_wards(&self, ui: &mut egui::Ui) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        if snapshot.wards.is_empty() {
            return;
        }
        egui::CollapsingHeader::new(format!("Wards · {}", snapshot.wards.len()))
            .id_salt("town_wards")
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("ward_roll")
                    .max_height(240.0)
                    .show_rows(
                        ui,
                        ui.text_style_height(&egui::TextStyle::Body),
                        snapshot.wards.len(),
                        |ui, range| {
                            for ward in &snapshot.wards[range] {
                                ui.label(format!(
                                    "Ward {} ({}, {}) · {}/{} residents · {} buildings",
                                    ward.id,
                                    ward.x,
                                    ward.y,
                                    ward.residents,
                                    ward.housing,
                                    ward.completed_buildings,
                                ))
                                .on_hover_text(format!(
                                    "Grain {} · Water {} · Timber {}",
                                    ward.grain, ward.water, ward.timber
                                ));
                            }
                        },
                    );
            });
    }

    pub(super) fn draw_fact_page(&self, ui: &mut egui::Ui, name: &str) {
        const PAGE_SIZE: usize = 24;

        let Ok(world) = self.state.world.try_lock() else {
            ui.label("Waiting for the current turn to finish.");
            return;
        };
        let Some(agent) = world.agent(name) else {
            return;
        };
        let facts = &agent.facts;
        if facts.is_empty() {
            ui.label("No facts recorded.");
            return;
        }
        let page_id = ui.scope_id().with(("facts_page", name));
        let page = ui
            .data(|d| d.get_temp::<usize>(page_id).unwrap_or_default())
            .min((facts.len() - 1) / PAGE_SIZE);
        let from = page * PAGE_SIZE;
        let to = (from + PAGE_SIZE).min(facts.len());
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(page > 0, egui::Button::new("Previous"))
                .clicked()
            {
                ui.data_mut(|d| d.insert_temp(page_id, page - 1));
            }
            if ui
                .add_enabled(to < facts.len(), egui::Button::new("Next"))
                .clicked()
            {
                ui.data_mut(|d| d.insert_temp(page_id, page + 1));
            }
            ui.label(format!("{}–{} of {}", from + 1, to, facts.len()));
        });
        for fact in facts.range(from..to) {
            ui.label(format!(
                "#{} · {}: {} · confidence {:.2}",
                fact.id, fact.subject, fact.text, fact.confidence
            ));
            ui.label(
                RichText::new(format!(
                    "Since turn {} · {} · invalidated {} · expired {}",
                    fact.valid_at,
                    if fact.live(world.turn) {
                        "current"
                    } else {
                        "historical"
                    },
                    fact.invalid_at
                        .map_or_else(|| "none".into(), |t| t.to_string()),
                    fact.expired_at
                        .map_or_else(|| "none".into(), |t| t.to_string()),
                ))
                .weak()
                .small(),
            );
        }
    }
}
