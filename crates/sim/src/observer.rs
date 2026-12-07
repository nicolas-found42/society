//! Rules applied by the interactive observers around the pure engine step.

use crate::{Event, EventKind, Place, TurnRecord, World};

/// Advance one interactive turn and return its record and civic event count.
///
/// # Errors
/// Returns the engine's error if the world has halted.
pub fn step(w: &mut World) -> Result<(TurnRecord, usize), String> {
    let record = crate::turn::step(w)?;
    Ok((record, apply_village_systems(w)))
}

/// Providence controls shared by the native and browser observers.
#[derive(Debug, Clone, Copy)]
pub enum VillageIntervention {
    RingBell,
    HarvestFeast,
    MerchantCaravan,
    ShrineBlessing,
    HerbalRemedy,
}

impl VillageIntervention {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::RingBell => "ring_bell",
            Self::HarvestFeast => "harvest_feast",
            Self::MerchantCaravan => "merchant_caravan",
            Self::ShrineBlessing => "shrine_blessing",
            Self::HerbalRemedy => "herbal_remedy",
        }
    }

    /// Apply this intervention at the current turn and return its status label.
    #[allow(
        clippy::too_many_lines,
        reason = "each intervention keeps its state changes and event together"
    )]
    pub fn apply(self, w: &mut World) -> &'static str {
        let turn = w.turn;
        match self {
            Self::RingBell => {
                let market = find_place(w, "market");
                for a in w.agents.iter_mut().filter(|a| a.alive) {
                    a.place = market;
                }
                w.push_event(Event {
                    turn,
                    actor: "Parish Bell".into(),
                    place: market,
                    kind: EventKind::System,
                    action: "assembly_bell".into(),
                    text: "The bronze parish bell tolled across the commons, summoning all living villagers to the Market square.".into(),
                    spoken: false,
                    social: Some("civic".into()),
                    intensity: Some(0.9),
                    grounded: Some(1.0),
                    divine: true,
                });
                "rang parish bell; villagers gathered at Market"
            },
            Self::HarvestFeast => {
                let granary = find_place(w, "granary");
                for a in w.agents.iter_mut().filter(|a| a.alive) {
                    a.hunger = 0;
                    a.thirst = 0;
                    a.hope = (a.hope + 0.5).min(4.0);
                    a.stress = (a.stress - 0.5).max(0.0);
                }
                w.village_morale = (w.village_morale + 0.4).min(4.0);
                w.push_event(Event {
                    turn,
                    actor: "Village Commons".into(),
                    place: granary,
                    kind: EventKind::Harvest,
                    action: "grand_feast".into(),
                    text: "A communal feast of fresh loaves, cider, and roasted roots restored every villager's spirit.".into(),
                    spoken: false,
                    social: Some("celebration".into()),
                    intensity: Some(0.95),
                    grounded: Some(1.0),
                    divine: true,
                });
                "held grand parish feast"
            },
            Self::MerchantCaravan => {
                let market = find_place(w, "market");
                for a in w.agents.iter_mut().filter(|a| a.alive) {
                    a.food += 1;
                    a.coin += 2;
                    if a.tools == 0 {
                        a.tools = 1;
                    }
                }
                w.push_event(Event {
                    turn,
                    actor: "Peddler Caravan".into(),
                    place: market,
                    kind: EventKind::Trade,
                    action: "caravan_arrival".into(),
                    text: "Wagons from the valley road rolled into the Market, trading iron tools, grain, and silver coin.".into(),
                    spoken: false,
                    social: Some("mercantile".into()),
                    intensity: Some(0.8),
                    grounded: Some(1.0),
                    divine: true,
                });
                "merchant caravan supplied the village"
            },
            Self::ShrineBlessing => {
                let shrine = find_place(w, "shrine");
                for a in w.agents.iter_mut().filter(|a| a.alive) {
                    a.hope = (a.hope + 0.6).min(4.0);
                    a.devotion = (a.devotion + 0.4).min(4.0);
                    a.stress = (a.stress - 0.4).max(0.0);
                    a.warmth = (a.warmth + 1).min(4);
                }
                w.village_morale = (w.village_morale + 0.5).min(4.0);
                w.push_event(Event {
                    turn,
                    actor: "Shrine Altar".into(),
                    place: shrine,
                    kind: EventKind::Divine,
                    action: "providence_blessing".into(),
                    text: "Warm golden light settled over the Shrine stones, lifting dread and kindling hope across the parish.".into(),
                    spoken: false,
                    social: Some("sacred".into()),
                    intensity: Some(1.0),
                    grounded: Some(1.0),
                    divine: true,
                });
                "blessed the village shrine"
            },
            Self::HerbalRemedy => {
                let well = find_place(w, "well");
                for a in w.agents.iter_mut().filter(|a| a.alive) {
                    a.ailment = None;
                    a.health = (a.health + 3).min(10);
                    a.herbs += 1;
                }
                w.push_event(Event {
                    turn,
                    actor: "Apothecary Guild".into(),
                    place: well,
                    kind: EventKind::Heal,
                    action: "parish_remedy".into(),
                    text: "Steeped willow-bark and clean spring draughts cleared every fever and ailment in the village.".into(),
                    spoken: false,
                    social: Some("healing".into()),
                    intensity: Some(0.9),
                    grounded: Some(1.0),
                    divine: true,
                });
                "cured village ailments"
            },
        }
    }
}

/// Record an observer-authored event at the market.
pub fn write_chronicle(w: &mut World, text: String) {
    let turn = w.turn;
    let market = find_place(w, "market");
    w.push_event(Event {
        turn,
        actor: "Chronicle".into(),
        place: market,
        kind: EventKind::Divine,
        action: "decree".into(),
        text: text.into(),
        spoken: false,
        social: Some("providence".into()),
        intensity: Some(0.85),
        grounded: Some(1.0),
        divine: true,
    });
}

/// Execute emergent village-level systemic mechanics after a simulation turn:
/// emergency parish rationing, herbalist triage, guild apprenticeships,
/// shrine counsel, and seasonal festivals.
#[allow(
    clippy::too_many_lines,
    reason = "civic rules execute in this order and publish their events together"
)]
pub fn apply_village_systems(w: &mut World) -> usize {
    if w.turn == 0 {
        return 0;
    }
    let mut emitted = Vec::new();
    let turn = w.turn;
    let season_id = w.season().id().to_owned();
    let temp = w.temperature_c;

    // 1. Seasonal Festival & Parish Gathering every 12 turns.
    if turn.is_multiple_of(12) {
        let (festival_name, festival_place, text) = match season_id.as_str() {
            "spring" => (
                "festival:sowing",
                "shrine",
                "The village gathered at the Shrine for the Spring Sowing Blessing, sharing seed-cake and renewing vows.",
            ),
            "summer" => (
                "festival:fair",
                "market",
                "Lanterns hung above the Market for the High Summer Fair as villagers traded crafts and sang old ballads.",
            ),
            "autumn" => (
                "festival:harvest_feast",
                "granary",
                "The long trestle tables by the Granary groaned under the Autumn Harvest Feast, easing old grievances.",
            ),
            _ => (
                "festival:hearth_vigil",
                "hut",
                "Villagers kept the Midwinter Hearth Vigil together, banking embers against the deep frost.",
            ),
        };
        let target_place = find_place(w, festival_place);
        let mut actor_name = "Village Council".to_owned();
        for a in w.agents.iter_mut().filter(|a| a.alive) {
            if actor_name == "Village Council" {
                actor_name.clone_from(&a.name);
            }
            a.hope = (a.hope + 0.35).min(4.0);
            a.stress = (a.stress - 0.30).max(0.0);
            if season_id == "autumn" && a.hunger > 0 {
                a.hunger = a.hunger.saturating_sub(1);
            }
            if season_id == "winter" {
                a.warmth = (a.warmth + 1).min(4);
            }
        }
        w.village_morale = (w.village_morale + 0.25).min(4.0);
        emitted.push(Event {
            turn,
            actor: actor_name.into(),
            place: target_place,
            kind: EventKind::System,
            action: festival_name.into(),
            text: text.into(),
            spoken: false,
            social: Some("communal".into()),
            intensity: Some(0.85),
            grounded: Some(1.0),
            divine: false,
        });
    }

    // 2. Parish Mutual Aid & Emergency Rationing for critically starving/parched villagers.
    let needy: Vec<(String, Place, bool, bool)> = w
        .agents
        .iter()
        .filter(|a| a.alive && ((a.hunger >= 2 && a.food == 0) || (a.thirst >= 2 && a.water == 0)))
        .map(|a| {
            (
                a.name.clone(),
                a.place,
                a.hunger >= 2 && a.food == 0,
                a.thirst >= 2 && a.water == 0,
            )
        })
        .collect();

    for (recipient_name, place, needs_food, needs_water) in needy {
        if needs_food {
            if let Some(donor_idx) = w.agents.iter().position(|d| {
                d.alive
                    && d.name != recipient_name
                    && d.food >= 3
                    && (d.place == place || d.role.id() == "steward")
            }) {
                let donor_name = w.agents[donor_idx].name.clone();
                w.agents[donor_idx].food -= 1;
                w.agents[donor_idx].standing = (w.agents[donor_idx].standing + 0.12).min(4.0);
                if let Some(rec) = w.agent_mut(&recipient_name) {
                    rec.food += 1;
                    rec.hope = (rec.hope + 0.2).min(4.0);
                }
                emitted.push(Event {
                    turn,
                    actor: donor_name.clone().into(),
                    place,
                    kind: EventKind::Transfer,
                    action: "parish_relief".into(),
                    text: format!(
                        "{donor_name} distributed emergency parish grain to {recipient_name}."
                    )
                    .into(),
                    spoken: false,
                    social: Some("altruistic".into()),
                    intensity: Some(0.65),
                    grounded: Some(1.0),
                    divine: false,
                });
            }
        }
        if needs_water {
            if let Some(donor_idx) = w.agents.iter().position(|d| {
                d.alive
                    && d.name != recipient_name
                    && d.water >= 3
                    && (d.place == place || d.role.id() == "steward")
            }) {
                let donor_name = w.agents[donor_idx].name.clone();
                w.agents[donor_idx].water -= 1;
                if let Some(rec) = w.agent_mut(&recipient_name) {
                    rec.water += 1;
                }
                emitted.push(Event {
                    turn,
                    actor: donor_name.clone().into(),
                    place,
                    kind: EventKind::Transfer,
                    action: "water_relief".into(),
                    text: format!(
                        "{donor_name} shared a skin of well water with parched {recipient_name}."
                    )
                    .into(),
                    spoken: false,
                    social: Some("supportive".into()),
                    intensity: Some(0.60),
                    grounded: Some(1.0),
                    divine: false,
                });
            }
        }
    }

    // 3. Herbalist Apothecary Triage for co-located sick villagers.
    if turn.is_multiple_of(2) {
        let healers: Vec<(String, Place)> = w
            .agents
            .iter()
            .filter(|a| {
                a.alive && a.herbs >= 1 && (a.skills.herbalism >= 3 || a.role.id() == "herbalist")
            })
            .map(|a| (a.name.clone(), a.place))
            .collect();
        for (healer_name, place) in healers {
            if let Some(patient_name) = w
                .agents
                .iter()
                .find(|p| {
                    p.alive
                        && p.name != healer_name
                        && p.place == place
                        && (p.ailment.is_some() || p.health <= 6)
                })
                .map(|p| p.name.clone())
            {
                if let Some(h) = w.agent_mut(&healer_name) {
                    if h.herbs == 0 {
                        continue;
                    }
                    h.herbs -= 1;
                    h.standing = (h.standing + 0.1).min(4.0);
                }
                if let Some(p) = w.agent_mut(&patient_name) {
                    p.health = (p.health + 2).min(10);
                    p.stress = (p.stress - 0.25).max(0.0);
                    if p.health >= 8 {
                        p.ailment = None;
                    }
                }
                emitted.push(Event {
                    turn,
                    actor: healer_name.clone().into(),
                    place,
                    kind: EventKind::Heal,
                    action: "poultice_triage".into(),
                    text: format!(
                        "{healer_name} steeped bitter herbs to tend {patient_name}'s constitution."
                    )
                    .into(),
                    spoken: false,
                    social: Some("caring".into()),
                    intensity: Some(0.70),
                    grounded: Some(1.0),
                    divine: false,
                });
                break;
            }
        }
    }

    // 4. Guild Apprenticeship & Skill Transmission every 5 turns.
    if turn.is_multiple_of(5) {
        let mut mentored: Option<(String, String, Place, &'static str)> = None;
        for i in 0..w.agents.len() {
            for j in 0..w.agents.len() {
                if i == j || !w.agents[i].alive || !w.agents[j].alive {
                    continue;
                }
                if w.agents[i].place != w.agents[j].place {
                    continue;
                }
                let mentor = &w.agents[i];
                let pupil = &w.agents[j];
                let place = mentor.place;
                let skill_match = match place.id() {
                    "field" if mentor.skills.farming >= 4 && pupil.skills.farming < 3 => {
                        Some("farming")
                    },
                    "woods" if mentor.skills.forestry >= 4 && pupil.skills.forestry < 3 => {
                        Some("forestry")
                    },
                    "market" | "hut" if mentor.skills.craft >= 4 && pupil.skills.craft < 3 => {
                        Some("craft")
                    },
                    "shrine" if mentor.skills.counsel >= 4 && pupil.skills.counsel < 3 => {
                        Some("counsel")
                    },
                    "granary" if mentor.skills.stewardship >= 4 && pupil.skills.stewardship < 3 => {
                        Some("stewardship")
                    },
                    _ if mentor.skills.herbalism >= 4 && pupil.skills.herbalism < 3 => {
                        Some("herbalism")
                    },
                    _ => None,
                };
                if let Some(skill) = skill_match {
                    mentored = Some((mentor.name.clone(), pupil.name.clone(), place, skill));
                    break;
                }
            }
            if mentored.is_some() {
                break;
            }
        }
        if let Some((mentor_name, pupil_name, place, skill)) = mentored {
            if let Some(pupil) = w.agent_mut(&pupil_name) {
                match skill {
                    "farming" => pupil.skills.farming = (pupil.skills.farming + 1).min(5),
                    "forestry" => pupil.skills.forestry = (pupil.skills.forestry + 1).min(5),
                    "craft" => pupil.skills.craft = (pupil.skills.craft + 1).min(5),
                    "counsel" => pupil.skills.counsel = (pupil.skills.counsel + 1).min(5),
                    "stewardship" => {
                        pupil.skills.stewardship = (pupil.skills.stewardship + 1).min(5);
                    },
                    _ => pupil.skills.herbalism = (pupil.skills.herbalism + 1).min(5),
                }
            }
            emitted.push(Event {
                turn,
                actor: mentor_name.clone().into(),
                place,
                kind: EventKind::Bond,
                action: "guild_apprenticeship".into(),
                text: format!(
                    "{mentor_name} instructed {pupil_name} in the finer points of {skill}."
                )
                .into(),
                spoken: false,
                social: Some("mentorship".into()),
                intensity: Some(0.55),
                grounded: Some(1.0),
                divine: false,
            });
        }
    }

    // 5. Cold Snap Hearth Huddle when temperature drops near freezing.
    if temp <= 2 && turn.is_multiple_of(4) {
        let hut = find_place(w, "hut");
        for a in w.agents.iter_mut().filter(|a| a.alive && a.place == hut) {
            a.warmth = (a.warmth + 1).min(4);
        }
    }

    let count = emitted.len();
    for ev in emitted {
        w.push_event(ev);
    }
    count
}

fn find_place(w: &World, id: &str) -> Place {
    w.places
        .iter()
        .find(|(p, _)| p.id() == id)
        .map_or(Place::Market, |(p, _)| *p)
}
