//! The window. Deliberately read-mostly: the society runs in the engine and is
//! driven through the dev server, so the UI is an observer, not the owner of
//! state.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{Color32, RichText};
use society_server::{AppState, TurnLog};
use society_sim::turn::AgentTurn;
use society_sim::{Agent, Building, BuildingKind, Event, EventKind, Place, PlaceState, World};

const MAP_W: f32 = 420.0;
const MAP_H: f32 = 360.0;

/// Presentation is independent of the simulation multiplier.
const FRAME_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 120);

/// Everything the command line decides about how the window opens.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Launch<'a> {
    pub port: u16,
    pub view: &'a str,
    pub select: Option<&'a str>,
    pub expand_factors: bool,
    pub select_none: bool,
    pub size: Option<(f32, f32)>,
    pub autostart: bool,
    pub speed: u16,
    pub focus: bool,
}

pub(crate) fn run(
    rt: tokio::runtime::Handle,
    state: AppState,
    launch: Launch<'_>,
) -> Result<(), eframe::Error> {
    let Launch {
        port, size, focus, ..
    } = launch;
    // winit activates the whole app on launch by default, which takes focus
    // from whatever the user is doing. Stay passive unless --focus was
    // requested.
    let options = eframe::NativeOptions {
        #[cfg(target_os = "macos")]
        event_loop_builder: Some(Box::new(move |builder| {
            use winit::platform::macos::EventLoopBuilderExtMacOS as _;
            builder.with_activate_ignoring_other_apps(focus);
        })),
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(size.unwrap_or((1120.0, 760.0)))
            .with_min_inner_size([900.0, 600.0])
            .with_active(focus)
            .with_title(format!("society · :{port}")),
        ..Default::default()
    };
    eframe::run_native(
        "society",
        options,
        Box::new(move |_cc| Ok(Box::new(App::new(rt, state, launch)))),
    )
}

struct App {
    rt: tokio::runtime::Handle,
    state: AppState,
    snapshot: Option<Snapshot>,
    observed_revision: Option<u64>,
    ring_layout: Option<RingLayout>,
    motion: BTreeMap<String, Motion>,
    frame_pacing: FramePacing,
    turns: TurnLog,
    selected: Option<String>,
    selected_place: Option<String>,
    inspector: Option<Inspector>,
    tab: Tab,
    roster_filter: RosterFilter,
    roster_search: String,
    feed_filter: FeedFilter,
    feed_search: String,
    feed_layout_key: Option<(f32, f32, FeedFilter, String)>,
    feed_heights: BTreeMap<u64, (f32, usize)>,
    custom_event_text: String,
    theme_applied: bool,
    /// Open the decision-factors disclosure on first draw. Screenshot aid only.
    expand_factors: bool,
    auto: bool,
    speed: f32,
    last_turn: Instant,
    /// Wake the observer as soon as a worker has committed its results.
    repaint: Option<egui::Context>,
    status: String,
    busy: bool,
    pending: Option<PendingTurn>,
}

/// A turn worker reports completion; records are published through `AppState::run`.
type PendingTurn = (std::sync::mpsc::Receiver<(usize, Option<String>)>, Instant);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    World,
    Council,
    Feed,
    Inspector,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RosterFilter {
    All,
    Living,
    Distressed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FeedFilter {
    All,
    Social,
    Economy,
    Crisis,
    Sacred,
}

#[derive(Clone, Copy)]
enum VillageIntervention {
    RingBell,
    HarvestFeast,
    MerchantCaravan,
    ShrineBlessing,
    HerbalRemedy,
}

impl VillageIntervention {
    const fn label(self) -> &'static str {
        match self {
            Self::RingBell => "ring_bell",
            Self::HarvestFeast => "harvest_feast",
            Self::MerchantCaravan => "merchant_caravan",
            Self::ShrineBlessing => "shrine_blessing",
            Self::HerbalRemedy => "herbal_remedy",
        }
    }
}

#[derive(Clone)]
struct Snapshot {
    turn: u64,
    day: u64,
    season: String,
    time_of_day: String,
    weather_kind: String,
    weather: f32,
    temperature_c: i32,
    village_morale: f32,
    halted: Option<String>,
    agents: Vec<AgentView>,
    places: Vec<PlaceView>,
    events: Vec<Event>,
    completed_buildings: usize,
    population: u64,
    census_year: u64,
    wards: Arc<[society_sim::WardSummary]>,
    report: VillageReport,
}

/// Keep the current agent record; archived facts load in the inspector.
#[derive(Clone)]
struct AgentView {
    agent: Agent,
    fact_count: usize,
    death: Option<DeathView>,
    legal_actions: Vec<String>,
}

impl std::ops::Deref for AgentView {
    type Target = Agent;
    fn deref(&self) -> &Agent {
        &self.agent
    }
}

#[derive(Clone)]
struct DeathView {
    turn: u64,
    cause: String,
}

#[derive(Clone)]
struct PlaceView {
    place: Place,
    state: PlaceState,
    present: Vec<String>,
    completed_buildings: usize,
    site: Option<Building>,
}

#[derive(Clone)]
struct VillageReport {
    era_name: String,
    daily_phase: String,
    daily_detail: String,
    leader: Option<LeaderView>,
    decrees: Vec<DecreeView>,
    commodities: Vec<CommodityQuote>,
    prosperity_score: f32,
    gini_coin: f32,
    households: Vec<HouseholdView>,
    factions: Vec<FactionView>,
    feuds: Vec<FeudView>,
    rumors: Vec<RumorView>,
    memorials: Vec<MemorialView>,
}

#[derive(Clone)]
struct LeaderView {
    name: String,
    role: String,
    title: String,
    support: f32,
}

#[derive(Clone)]
struct DecreeView {
    title: String,
    domain: String,
    summary: String,
    urgent: bool,
}

#[derive(Clone)]
struct CommodityQuote {
    name: &'static str,
    stockpile: u32,
    carried: u32,
    total: u32,
    price_coin: f32,
    status: &'static str,
}

#[derive(Clone)]
struct HouseholdView {
    title: String,
    hearth_place: String,
    members: Vec<String>,
    wealth: u32,
    food: u32,
    tradition: String,
}

#[derive(Clone)]
struct FactionView {
    name: String,
    ethos: String,
    members: Vec<String>,
    cohesion: f32,
}

#[derive(Clone)]
struct FeudView {
    a: String,
    b: String,
    grudge: f32,
    reason: String,
}

#[derive(Clone)]
struct RumorView {
    speaker: String,
    subject: String,
    text: String,
    turn: u64,
    kind: &'static str,
}

#[derive(Clone)]
struct MemorialView {
    name: String,
    role: String,
    generation: u8,
    turn: u64,
    cause: String,
}

/// Format a concise multi-line text summary of the village's civic, economic,
/// and social state for CLI inspection.
pub(crate) fn format_village_digest(w: &World) -> String {
    let rep = VillageReport::analyze(w);
    let leader = rep.leader.as_ref().map_or_else(
        || "None elected".into(),
        |l| format!("{} ({}, support {:.1})", l.name, l.title, l.support),
    );
    let decrees = rep
        .decrees
        .iter()
        .map(|d| d.title.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "  era: {} · schedule: {}\n  reeve: {} · prosperity: {:.1}/100 · decrees: [{}]",
        rep.era_name, rep.daily_phase, leader, rep.prosperity_score, decrees
    )
}

/// Execute emergent village-level systemic mechanics after a simulation turn:
/// emergency parish rationing, herbalist triage, guild apprenticeships,
/// shrine counsel, and seasonal festivals.
pub(crate) fn apply_village_systems(w: &mut World) -> usize {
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

impl VillageReport {
    fn analyze(w: &World) -> Self {
        let living: Vec<&Agent> = w.living().collect();
        let pop = living.len().max(1) as f32;

        // 1. Elect / recognize Reeve (Village Leader)
        let leader = living
            .iter()
            .max_by(|a, b| {
                let score = |x: &Agent| {
                    let incoming_trust: f32 = living
                        .iter()
                        .filter(|o| o.name != x.name)
                        .map(|o| o.trust_of(&x.name))
                        .sum::<f32>()
                        / pop;
                    f32::mul_add(
                        f32::from(x.skills.counsel),
                        0.35,
                        f32::mul_add(f32::from(x.skills.stewardship), 0.45, x.standing * 1.4),
                    ) + incoming_trust
                };
                score(a)
                    .partial_cmp(&score(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|a| {
                let incoming_trust: f32 = living
                    .iter()
                    .filter(|o| o.name != a.name)
                    .map(|o| o.trust_of(&a.name))
                    .sum::<f32>()
                    / (living.len().saturating_sub(1).max(1) as f32);
                let title = match a.role.id() {
                    "steward" => "High Steward",
                    "elder" => "Parish Elder",
                    "herbalist" => "Herb-Warden",
                    "smith" | "builder" => "Guildmaster",
                    _ => "Village Reeve",
                };
                LeaderView {
                    name: a.name.clone(),
                    role: humanize(a.role.id()),
                    title: title.into(),
                    support: f32::midpoint(a.standing, incoming_trust).clamp(0.0, 4.0),
                }
            });

        // 2. Commodity totals & dynamic market pricing
        let mut sp_food = 0_u32;
        let mut sp_water = 0_u32;
        let mut sp_timber = 0_u32;
        let mut sp_herbs = 0_u32;
        let mut sp_tools = 0_u32;
        for (_, st) in &w.places {
            sp_food += st.food;
            sp_water += st.water;
            sp_timber += st.wood;
            sp_herbs += st.herbs;
            sp_tools += st.tools;
        }
        let mut c_food = 0_u32;
        let mut c_water = 0_u32;
        let mut c_timber = 0_u32;
        let mut c_herbs = 0_u32;
        let mut c_tools = 0_u32;
        for a in &living {
            c_food += a.food;
            c_water += a.water;
            c_timber += a.wood;
            c_herbs += a.herbs;
            c_tools += a.tools;
        }

        let season_id = w.season().id();
        let quote = |name: &'static str, sp: u32, car: u32, base: f32, target_per_cap: f32| {
            let total = sp + car;
            let demand = (pop * target_per_cap).max(1.0);
            let ratio = (demand / (total as f32 + 1.0)).clamp(0.4, 3.5);
            let price = (base * ratio).clamp(0.5, 18.0);
            let status = if (total as f32) < demand * 0.55 {
                "Scarcity"
            } else if (total as f32) > demand * 1.45 {
                "Surplus"
            } else {
                "Balanced"
            };
            CommodityQuote {
                name,
                stockpile: sp,
                carried: car,
                total,
                price_coin: price,
                status,
            }
        };

        let wood_demand = if season_id == "winter" || w.temperature_c <= 5 {
            3.5
        } else {
            2.0
        };
        let commodities = vec![
            quote("Food", sp_food, c_food, 2.0, 3.5),
            quote("Water", sp_water, c_water, 1.5, 3.0),
            quote("Wood", sp_timber, c_timber, 2.2, wood_demand),
            quote("Herbs", sp_herbs, c_herbs, 3.5, 1.4),
            quote("Tools", sp_tools, c_tools, 5.0, 1.2),
        ];

        // 3. Active Civic Decrees derived from live conditions
        let mut decrees = Vec::new();
        let hungry_count = living.iter().filter(|a| a.hunger >= 2).count();
        let sick_count = living.iter().filter(|a| a.ailment.is_some()).count();
        let cold_count = living.iter().filter(|a| a.warmth <= 1).count();
        let damaged_places = w.places.iter().filter(|(_, s)| s.condition <= 3).count();

        if hungry_count > 0 || sp_food + c_food < (living.len() as u32 * 2) {
            decrees.push(DecreeView {
                title: "Statute of the Parish Granary".into(),
                domain: "Rationing".into(),
                summary: format!(
                    "Priority grain distribution to {} hungry villager(s); hoarding discouraged.",
                    hungry_count.max(1)
                ),
                urgent: true,
            });
        }
        if sick_count > 0 {
            decrees.push(DecreeView {
                title: "Apothecary & Well Quarantine".into(),
                domain: "Public Health".into(),
                summary: format!(
                    "Herbalists mobilized to treat {sick_count} afflicted villager(s) with poultices."
                ),
                urgent: true,
            });
        }
        if w.temperature_c <= 5 || cold_count > 0 || season_id == "winter" {
            decrees.push(DecreeView {
                title: "Frost-Watch & Hearth Charter".into(),
                domain: "Shelter".into(),
                summary: "Keep the communal Hut hearth lit and gather timber before nightfall."
                    .into(),
                urgent: cold_count > 0,
            });
        }
        if damaged_places > 0 {
            decrees.push(DecreeView {
                title: "Corvée Repair Levy".into(),
                domain: "Works".into(),
                summary: format!(
                    "{damaged_places} village structure(s) require timber and tool maintenance."
                ),
                urgent: false,
            });
        }
        if decrees.is_empty() {
            decrees.push(DecreeView {
                title: "Charter of the Open Commons".into(),
                domain: "Commerce & Peace".into(),
                summary:
                    "Free barter at the Market, apprentice instruction, and seasonal stewardship."
                        .into(),
                urgent: false,
            });
        }

        // 4. Daily Schedule Phase
        let (daily_phase, daily_detail) = match w.time_of_day().id() {
            "dawn" | "morning" => (
                "Morning Bell · Well & Field Labor".into(),
                "Villagers draw water at the Well and head to the Field and Woods.".into(),
            ),
            "midday" | "afternoon" | "day" => (
                "High Sun · Market & Guild Craft".into(),
                "Peak trading at the Market, tool crafting, and harvest storage at the Granary."
                    .into(),
            ),
            "dusk" | "evening" => (
                "Vesper Bell · Hearthside & Counsel".into(),
                "Supper rations shared, promises weighed, and prayers offered at the Shrine."
                    .into(),
            ),
            _ => (
                "Night Watch · Slumber & Reflection".into(),
                "Villagers rest by the Hut hearth and consolidate memories into reflections."
                    .into(),
            ),
        };

        // 5. Households & Dynasties
        let mut assigned = BTreeSet::new();
        let mut households = Vec::new();
        for a in &w.agents {
            if !a.alive || assigned.contains(&a.name) {
                continue;
            }
            let mut members = vec![a.name.clone()];
            assigned.insert(a.name.clone());
            if let Some(p) = &a.partner {
                if !assigned.contains(p) && w.agents.iter().any(|x| x.name == *p && x.alive) {
                    members.push(p.clone());
                    assigned.insert(p.clone());
                }
            }
            for other in &w.agents {
                if other.alive
                    && !assigned.contains(&other.name)
                    && (other.parents.contains(&a.name)
                        || a.parents.contains(&other.name)
                        || (!a.parents.is_empty() && a.parents == other.parents))
                {
                    members.push(other.name.clone());
                    assigned.insert(other.name.clone());
                }
            }
            let wealth: u32 = members
                .iter()
                .filter_map(|n| w.agent(n))
                .map(|m| m.coin + m.tools * 3 + m.wood + m.herbs * 2)
                .sum();
            let food: u32 = members
                .iter()
                .filter_map(|n| w.agent(n))
                .map(|m| m.food + m.water)
                .sum();
            let title = if members.len() > 1 {
                format!("House of {}", a.name)
            } else {
                format!("{}'s Homestead", a.name)
            };
            let tradition = a
                .memories
                .iter()
                .find(|m| {
                    matches!(
                        m.kind,
                        society_sim::MemoryKind::Tradition | society_sim::MemoryKind::Milestone
                    )
                })
                .map_or_else(
                    || format!("{} craft & parish duty", humanize(a.role.id())),
                    |m| m.text.clone(),
                );
            households.push(HouseholdView {
                title,
                hearth_place: a.place.title().to_owned(),
                members,
                wealth,
                food,
                tradition,
            });
        }

        // 6. Social Factions & Feuds
        let mut stewardship_circle = Vec::new();
        let mut craft_commons = Vec::new();
        let mut shrine_flock = Vec::new();
        for a in &living {
            if a.devotion >= 2.2 || a.place.id() == "shrine" || a.skills.counsel >= 3 {
                shrine_flock.push(a.name.clone());
            } else if a.standing >= 2.3 || a.skills.stewardship >= 3 || a.role.id() == "steward" {
                stewardship_circle.push(a.name.clone());
            } else {
                craft_commons.push(a.name.clone());
            }
        }
        let mut factions = Vec::new();
        if !stewardship_circle.is_empty() {
            factions.push(FactionView {
                name: "The Granary Bench".into(),
                ethos: "Order, granary reserves, and civic stewardship".into(),
                members: stewardship_circle,
                cohesion: 0.84,
            });
        }
        if !craft_commons.is_empty() {
            factions.push(FactionView {
                name: "Fellowship of Field & Timber".into(),
                ethos: "Practical labor, toolmaking, and mutual harvest".into(),
                members: craft_commons,
                cohesion: 0.78,
            });
        }
        if !shrine_flock.is_empty() {
            factions.push(FactionView {
                name: "Keepers of the Shrine Vow".into(),
                ethos: "Sacred oaths, herbal healing, and parish reconciliation".into(),
                members: shrine_flock,
                cohesion: 0.88,
            });
        }

        let mut feuds = Vec::new();
        for a in &living {
            for rel in &a.relations {
                if rel.grudge >= 1.2 && a.name < rel.other {
                    feuds.push(FeudView {
                        a: a.name.clone(),
                        b: rel.other.clone(),
                        grudge: rel.grudge,
                        reason: format!(
                            "Trust {:.1}/4 · Affinity {:.1}/4",
                            a.trust_of(&rel.other),
                            rel.affinity
                        ),
                    });
                }
            }
        }
        feuds.sort_by(|x, y| {
            y.grudge
                .partial_cmp(&x.grudge)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        // 7. Rumor Mill, Promises & Oral Lore
        let mut rumors = Vec::new();
        for a in &living {
            if let Some(p) = &a.promise {
                let status = match p.kept {
                    Some(true) => "Kept Oath",
                    Some(false) => "Broken Oath",
                    None => "Active Vow",
                };
                rumors.push(RumorView {
                    speaker: a.name.clone(),
                    subject: p.to.clone(),
                    text: format!("\"{}\"", p.text),
                    turn: p.made_turn,
                    kind: status,
                });
            }
            for b in a.beliefs.iter().rev().take(1) {
                rumors.push(RumorView {
                    speaker: b.source.clone().unwrap_or_else(|| a.name.clone()),
                    subject: b.about.clone(),
                    text: format!("{} is {}", b.about, b.value),
                    turn: b.as_of_tick,
                    kind: "Hearsay",
                });
            }
        }
        rumors.sort_by_key(|r| std::cmp::Reverse(r.turn));
        rumors.truncate(10);

        // 8. Memorials of the Fallen
        let memorials: Vec<MemorialView> = w
            .agents
            .iter()
            .filter(|a| !a.alive)
            .map(|a| {
                let (turn, cause) = w
                    .events
                    .iter()
                    .rev()
                    .find(|e| e.kind == EventKind::Death && e.actor.as_str() == a.name)
                    .map_or_else(
                        || (w.turn, "passed away".into()),
                        |e| (e.turn, death_cause(e.text)),
                    );
                MemorialView {
                    name: a.name.clone(),
                    role: humanize(a.role.id()),
                    generation: a.generation,
                    turn,
                    cause,
                }
            })
            .collect();

        // 9. Prosperity & Inequality Metrics
        let avg_health = living.iter().map(|a| f32::from(a.health)).sum::<f32>() / pop;
        let total_resources = (sp_food + c_food + sp_water + c_water + sp_timber + c_timber) as f32;
        let prosperity_score = (total_resources / (pop * 8.0))
            .clamp(0.0, 1.0)
            .mul_add(
                30.0,
                (avg_health / 10.0).mul_add(35.0, (w.village_morale / 4.0) * 35.0),
            )
            .clamp(0.0, 100.0);

        let coins: Vec<f32> = living.iter().map(|a| a.coin as f32).collect();
        let mean_coin = coins.iter().sum::<f32>() / pop;
        let gini_coin = if mean_coin <= 0.01 {
            0.0
        } else {
            let diff_sum: f32 = coins
                .iter()
                .flat_map(|x| coins.iter().map(move |y| (x - y).abs()))
                .sum();
            (diff_sum / (2.0 * pop * pop * mean_coin)).clamp(0.0, 1.0)
        };

        let era_name = if w.turn < 8 {
            "The Founding Charter".into()
        } else if hungry_count >= 2 || prosperity_score < 38.0 {
            "The Lean Rationing".into()
        } else if season_id == "winter" || w.temperature_c <= 2 {
            "The Great Frost Watch".into()
        } else if prosperity_score >= 75.0 && w.village_morale >= 2.8 {
            "The Golden Commons".into()
        } else {
            format!("The {} Stewardship", humanize(season_id))
        };

        Self {
            era_name,
            daily_phase,
            daily_detail,
            leader,
            decrees,
            commodities,
            prosperity_score,
            gini_coin,
            households,
            factions,
            feuds,
            rumors,
            memorials,
        }
    }
}

impl Snapshot {
    fn from_world(w: &World, previous: Option<&Self>) -> Self {
        let report = VillageReport::analyze(w);
        let census_year = w.town.census_year();
        let wards = previous
            .filter(|old| old.turn <= w.turn && old.census_year == census_year)
            .map_or_else(
                || {
                    w.town
                        .wards()
                        .iter()
                        .map(society_sim::Ward::summary)
                        .collect()
                },
                |old| Arc::clone(&old.wards),
            );
        Self {
            turn: w.turn,
            day: w.day,
            season: humanize(w.season().id()),
            time_of_day: humanize(w.time_of_day().id()),
            weather_kind: humanize(w.weather_kind.id()),
            weather: w.weather,
            temperature_c: w.temperature_c,
            village_morale: w.village_morale,
            halted: w.halted.clone(),
            agents: w
                .agents
                .iter()
                .map(|a| AgentView {
                    agent: a.observer_copy(),
                    fact_count: a.facts.len(),
                    legal_actions: if a.alive {
                        society_sim::affordances(w, a)
                    } else {
                        Vec::new()
                    },
                    death: (!a.alive)
                        .then(|| {
                            previous
                                .filter(|old| old.turn <= w.turn)
                                .and_then(|old| {
                                    old.agents.iter().find(|old_agent| {
                                        old_agent.name == a.name
                                            && old_agent.born_turn == a.born_turn
                                    })
                                })
                                .and_then(|old_agent| old_agent.death.clone())
                                .or_else(|| {
                                    w.events
                                        .iter()
                                        .rev()
                                        .find(|e| {
                                            e.kind == EventKind::Death && e.actor.as_str() == a.name
                                        })
                                        .map(|e| DeathView {
                                            turn: e.turn,
                                            cause: death_cause(e.text),
                                        })
                                })
                        })
                        .flatten(),
                })
                .collect(),
            places: w
                .places
                .iter()
                .map(|(place, state)| PlaceView {
                    place: *place,
                    state: state.clone(),
                    completed_buildings: w.buildings.completed_at(*place),
                    site: w
                        .buildings
                        .at(*place)
                        .last()
                        .filter(|b| !b.is_complete())
                        .cloned(),
                    present: w
                        .living()
                        .filter(|a| a.place == *place)
                        .map(|a| a.name.clone())
                        .collect(),
                })
                .collect(),
            // A bounded tail keeps the feed responsive in long-lived villages.
            // Persisted events remain visible immediately after a restart.
            events: w
                .events
                .iter()
                .rev()
                .take(400)
                .map(Event::into_owned)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect(),
            completed_buildings: w.completed_buildings(),
            population: w.population(),
            census_year,
            wards,
            report,
        }
    }
}

#[derive(Clone)]
struct Inspector {
    name: String,
    persona: String,
    /// The policy's term contributions from the villager's last recorded
    /// decision, newest first. Empty until she has taken a turn this session.
    factors: Vec<(String, f32)>,
}

fn fixed_place_pos(id: &str) -> egui::Pos2 {
    // Ring laid out by hand so the map is stable and legible: seven nodes,
    // adjacent pairs joined. Coordinates are in map-space, not screen-space.
    let (x, y) = match id {
        "granary" => (0.50, 0.12),
        "market" => (0.78, 0.28),
        "well" => (0.86, 0.58),
        "hut" => (0.66, 0.84),
        "shrine" => (0.34, 0.84),
        "woods" => (0.14, 0.58),
        "field" => (0.22, 0.28),
        _ => (0.5, 0.5),
    };
    egui::pos2(x * MAP_W, y * MAP_H)
}

const EDGES: [(&str, &str); 7] = [
    ("granary", "market"),
    ("granary", "field"),
    ("market", "well"),
    ("well", "hut"),
    ("hut", "shrine"),
    ("shrine", "woods"),
    ("woods", "field"),
];

fn feed_event_groups(events: &[Event]) -> BTreeMap<u64, Vec<&Event>> {
    let mut groups: BTreeMap<u64, Vec<&Event>> = BTreeMap::new();
    for event in events {
        groups.entry(event.turn).or_default().push(event);
    }
    groups
}

fn same_feed_event(a: &Event, b: &Event) -> bool {
    a.actor == b.actor
        && a.action == b.action
        && a.text == b.text
        && a.place == b.place
        && a.kind == b.kind
        && a.social == b.social
        && a.intensity.map(f32::to_bits) == b.intensity.map(f32::to_bits)
}

/// A bounded window of observed frame intervals, excluding idle wakeups.
#[derive(Default)]
struct FramePacing {
    last: Option<f64>,
    intervals: VecDeque<f64>,
}

impl FramePacing {
    fn sample(&mut self, now: f64) {
        if let Some(last) = self.last {
            let dt = now - last;
            if dt > 0.0 {
                if dt < 0.2 {
                    self.intervals.push_back(dt);
                    if self.intervals.len() > 120 {
                        self.intervals.pop_front();
                    }
                } else {
                    self.intervals.clear();
                }
            }
        }
        self.last = Some(now);
    }

    fn fps(&self) -> Option<f64> {
        (self.intervals.len() >= 10)
            .then(|| self.intervals.len() as f64 / self.intervals.iter().sum::<f64>())
    }
}

/// Cached collision-free destinations; animated hit targets follow the markers.
struct RingLayout {
    rect: egui::Rect,
    slots: BTreeMap<String, egui::Rect>,
}

struct Motion {
    position: egui::Pos2,
    target: egui::Pos2,
    updated_at: f64,
}

impl Motion {
    const fn new(position: egui::Pos2, now: f64) -> Self {
        Self {
            position,
            target: position,
            updated_at: now,
        }
    }

    fn retarget(&mut self, target: egui::Pos2, now: f64) {
        if self.target != target {
            self.target = target;
            // Idle time belongs to the old destination, never the new one.
            self.updated_at = now;
        }
    }

    fn advance(&mut self, now: f64, response: f32) {
        let dt = (now - self.updated_at).max(0.0) as f32;
        self.updated_at = now;
        // Exponential damping is frame-rate independent and retargets from
        // the displayed position, even when turns arrive faster than frames.
        self.position += (self.target - self.position) * (1.0 - (-dt / response).exp());
        if !self.is_moving() {
            self.position = self.target;
        }
    }

    fn is_moving(&self) -> bool {
        self.position.distance_sq(self.target) > 0.01
    }
}

fn animated_color(ctx: &egui::Context, id: &str, target: Color32) -> Color32 {
    let mut channels = target.to_array();
    for (index, channel) in channels.iter_mut().enumerate() {
        *channel =
            ctx.animate_value_with_time(egui::Id::unique((id, index)), f32::from(*channel), 0.25)
                as u8;
    }
    Color32::from_rgba_unmultiplied(channels[0], channels[1], channels[2], channels[3])
}

/// The playback multiplier is turns per second, independent of frame cadence.
fn playback_interval(speed: f32) -> Duration {
    Duration::from_secs_f32(1.0 / speed.clamp(1.0, 100.0)).max(FRAME_INTERVAL)
}

impl App {
    fn advance_playback(&mut self, now: Instant) {
        if !self.auto || self.busy {
            return;
        }
        let turns = playback_due(&mut self.last_turn, now, self.speed);
        if turns > 0 {
            self.request_turn(turns);
        }
    }
}

fn playback_due(last_turn: &mut Instant, now: Instant, speed: f32) -> usize {
    let interval = playback_interval(speed);
    let due = (now.duration_since(*last_turn).as_secs_f64() / interval.as_secs_f64()) as u32;
    if due == 0 {
        return 0;
    }
    // At most four turns can already be in flight when Pause is pressed.
    // Drop excess debt after a stall rather than trying to catch up forever.
    let turns = due.min(4);
    *last_turn = if due > 4 {
        now
    } else {
        *last_turn + interval * turns
    };
    turns as usize
}

impl App {
    fn new(rt: tokio::runtime::Handle, state: AppState, launch: Launch<'_>) -> Self {
        let Launch {
            view,
            select,
            expand_factors,
            select_none,
            autostart,
            speed,
            ..
        } = launch;
        // Default selection is the first villager, because the inspector must
        // have something in it when opened straight to that view.
        let first = state
            .world
            .try_lock()
            .ok()
            .and_then(|w| w.agents.first().map(|a| a.name.clone()))
            .unwrap_or_else(|| "Ada".into());
        let mut app = Self {
            rt,
            state,
            snapshot: None,
            observed_revision: None,
            ring_layout: None,
            motion: BTreeMap::new(),
            frame_pacing: FramePacing::default(),
            turns: TurnLog::new(),
            selected: if select_none {
                None
            } else {
                Some(select.map_or(first, str::to_owned))
            },
            selected_place: None,
            expand_factors,
            inspector: None,
            // A view flag lets a screenshot capture each panel without a click,
            // so observing the society never takes focus from the observer.
            tab: match view {
                "council" | "economy" | "chronicle" => Tab::Council,
                "feed" => Tab::Feed,
                "inspector" => Tab::Inspector,
                _ => Tab::World,
            },
            roster_filter: RosterFilter::All,
            roster_search: String::new(),
            feed_filter: FeedFilter::All,
            feed_search: String::new(),
            feed_layout_key: None,
            feed_heights: BTreeMap::new(),
            custom_event_text: String::new(),
            theme_applied: false,
            // The settlement keeps living on its own; a window that starts
            // paused would need a click just to grow.
            auto: autostart,
            speed: f32::from(speed),
            last_turn: Instant::now(),
            repaint: None,
            status: "ready".into(),
            busy: false,
            pending: None,
        };
        app.refresh();
        app
    }

    fn ensure_theme(&mut self, ctx: &egui::Context) {
        if self.theme_applied {
            return;
        }
        self.theme_applied = true;
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_rgb(22, 25, 31);
        visuals.window_fill = Color32::from_rgb(18, 20, 26);
        visuals.faint_bg_color = Color32::from_rgb(29, 33, 41);
        visuals.extreme_bg_color = Color32::from_rgb(14, 16, 21);
        visuals.selection.bg_fill = Color32::from_rgb(82, 62, 34);
        visuals.selection.stroke = egui::Stroke::new(1.5, Color32::from_rgb(235, 195, 115));
        visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(28, 32, 40);
        visuals.widgets.noninteractive.bg_stroke =
            egui::Stroke::new(1.0, Color32::from_rgb(52, 58, 70));
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(35, 40, 50);
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(48, 55, 68);
        visuals.widgets.active.bg_fill = Color32::from_rgb(65, 74, 92);
        ctx.set_visuals(visuals);
    }

    fn refresh(&mut self) {
        self.observed_revision = None;
        self.poll();
    }

    fn poll(&mut self) {
        // Revisions cover same-turn interventions, failed saves, and resets too.
        // Copy only shared turn handles when the observed revision advances.
        let state = self.state.clone();
        let revision = state
            .observer_revision
            .load(std::sync::atomic::Ordering::Acquire);
        if self.observed_revision != Some(revision) {
            if let Ok(w) = state.world.try_lock() {
                if let Ok(run) = state.run.try_lock() {
                    let next = Snapshot::from_world(&w, self.snapshot.as_ref());
                    if let Some(old) = &self.snapshot {
                        if next.turn <= old.turn {
                            self.feed_heights.clear();
                        } else {
                            // Only groups whose event tail changed need layout.
                            // Rebuilding all 400 saved events on every turn wastes
                            // most of a frame, even when they are offscreen.
                            let old_groups = feed_event_groups(&old.events);
                            let new_groups = feed_event_groups(&next.events);
                            for turn in old_groups.keys().chain(new_groups.keys()) {
                                let before = old_groups.get(turn).map_or(&[][..], Vec::as_slice);
                                let after = new_groups.get(turn).map_or(&[][..], Vec::as_slice);
                                if before.len() != after.len()
                                    || !before.iter().zip(after).all(|(a, b)| same_feed_event(a, b))
                                {
                                    self.feed_heights.remove(turn);
                                }
                            }
                            self.feed_heights.remove(&old.turn);
                            if let Some(record) = self.turns.back() {
                                self.feed_heights.remove(&record.turn);
                            }
                        }
                    }
                    self.snapshot = Some(next);
                    self.turns.clone_from(&run);
                    self.observed_revision = Some(revision);
                    self.ring_layout = None;
                }
            }
        }
        self.inspector = self.selected.as_deref().and_then(|name| {
            let a = self
                .snapshot
                .as_ref()?
                .agents
                .iter()
                .find(|a| a.name == name)?;
            Some(Inspector {
                name: a.name.clone(),
                persona: a.persona.clone(),
                factors: self
                    .turns
                    .iter()
                    .rev()
                    .find_map(|r| r.agents.iter().find(|at| at.name == name))
                    .map_or(Vec::new(), |at| at.factors.clone()),
            })
        });
    }

    fn trigger_intervention(&mut self, kind: VillageIntervention) {
        let state = self.state.clone();
        if let Ok(mut w) = state.world.try_lock() {
            let turn = w.turn;
            match kind {
                VillageIntervention::RingBell => {
                    let market = find_place(&w, "market");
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
                    self.status = "rang parish bell; villagers gathered at Market".into();
                },
                VillageIntervention::HarvestFeast => {
                    let granary = find_place(&w, "granary");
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
                    self.status = "held grand parish feast".into();
                },
                VillageIntervention::MerchantCaravan => {
                    let market = find_place(&w, "market");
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
                    self.status = "merchant caravan supplied the village".into();
                },
                VillageIntervention::ShrineBlessing => {
                    let shrine = find_place(&w, "shrine");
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
                    self.status = "blessed the village shrine".into();
                },
                VillageIntervention::HerbalRemedy => {
                    let well = find_place(&w, "well");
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
                    self.status = "cured village ailments".into();
                },
            }
            let label: &'static str = kind.label();
            let saved = state.save_observer(&w, "intervention", label);
            if !saved {
                self.status = "intervention applied in memory; save failed".into();
            }
        } else {
            self.status = "Village is busy; try the intervention again".into();
            state.audit(
                "intervention_skipped",
                0,
                serde_json::json!({"cause": "world_busy"}),
            );
        }
        self.poll();
    }

    fn inject_custom_chronicle(&mut self) {
        let text = self.custom_event_text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        if let Ok(mut w) = self.state.world.try_lock() {
            let turn = w.turn;
            let market = find_place(&w, "market");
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
            self.custom_event_text.clear();
            self.status = "inscribed custom event into village chronicle".into();
            if !self.state.save_observer(&w, "chronicle", "decree") {
                self.status = "chronicle applied in memory; save failed".into();
            }
        } else {
            self.status = "Village is busy; try adding the chronicle event again".into();
            self.state.audit(
                "chronicle_skipped",
                0,
                serde_json::json!({"cause": "world_busy"}),
            );
        }
        self.poll();
    }

    #[allow(
        clippy::significant_drop_tightening,
        reason = "world lock spans history publication so reset cannot interleave"
    )]
    fn request_turn(&mut self, n: usize) {
        if self.busy
            || self
                .snapshot
                .as_ref()
                .and_then(|s| s.halted.clone())
                .is_some()
        {
            return;
        }
        self.busy = true;
        self.status = format!("Simulating {n} {}…", if n == 1 { "turn" } else { "turns" });
        let st = self.state.clone();
        let started = Instant::now();
        let (tx, rx) = std::sync::mpsc::channel();
        let (auto, speed) = (self.auto, self.speed);
        let repaint = self.repaint.clone();
        self.rt.spawn(society_server::telemetry::OPERATION.scope(society_server::telemetry::operation_id(), async move {
            let result = {
                let waiting = Instant::now();
                let mut w = st.world.lock().await;
                st.audit("worker_started", w.turn, serde_json::json!({"turns": n, "auto": auto, "speed": speed}));
                st.audit("world_lock_acquired", w.turn, serde_json::json!({"source": "desktop", "wait_us": waiting.elapsed().as_micros()}));
                let mut recs = Vec::new();
                let mut err = None;
                for _ in 0..n {
                    let step_started = st.start_step(&w, "desktop");
                    match society_sim::turn::step(&mut w) {
                        Ok(r) => {
                            apply_village_systems(&mut w);
                            let committed = r.turn;
                            let saved = st.commit_turn(&w, &r, "desktop", step_started).await;
                            recs.push(r);
                            if let Err(e) = saved {
                                err =
                                    Some(format!("turn {committed} committed but not saved: {e}"));
                                break;
                            }
                        },
                        Err(e) => {
                            st.audit("turn_failed", w.turn, serde_json::json!({"source": "desktop", "halted": w.halted.is_some()}));
                            err = Some(e);
                            break;
                        },
                    }
                }
                let world_turn = w.turn;
                let completed = recs.len();
                if !recs.is_empty() {
                    st.record(recs).await;
                }
                st.audit(
                    "turns",
                    world_turn,
                    serde_json::json!({"committed": completed, "failed": err.is_some()}),
                );
                (completed, err)
            };
            // The window polls this channel; if it closed first the turn is
            // still durable in the save, journal and audit log, so the dropped
            // result leaves no unreconstructable gap.
            let _ = tx.send(result);
            if let Some(ctx) = repaint {
                ctx.request_repaint();
            }
        }));
        // Poll on the next frames rather than blocking here.
        self.pending = Some((rx, started));
    }
}

// The window keeps its own handle to the running turn so it never blocks the
// frame loop.
impl App {
    fn drain_pending(&mut self) {
        let Some((rx, started)) = self.pending.take() else {
            return;
        };
        match rx.try_recv() {
            Ok((completed, err)) => {
                self.busy = false;
                let secs = started.elapsed().as_secs_f32();
                if err.is_some() {
                    self.auto = false;
                }
                self.status = err.map_or_else(
                    || {
                        format!(
                            "{} {} · {:.0} ms",
                            completed,
                            if completed == 1 { "turn" } else { "turns" },
                            secs * 1000.0
                        )
                    },
                    |e| format!("Playback paused: {e}"),
                );
            },
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.pending = Some((rx, started));
            },
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.busy = false;
                self.auto = false;
                self.status = "turn worker vanished; playback paused".into();
                self.state.audit(
                    "worker_disconnected",
                    0,
                    serde_json::json!({"elapsed_us": started.elapsed().as_micros()}),
                );
            },
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, root: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw_ui(root);
    }
}

impl App {
    fn draw_ui(&mut self, root: &mut egui::Ui) {
        let ctx = root.ctx().clone();
        self.ensure_theme(&ctx);
        self.frame_pacing.sample(ctx.input(|i| i.time));
        self.drain_pending();
        self.poll();

        self.repaint = Some(ctx.clone());
        self.advance_playback(Instant::now());
        let halted = self.snapshot.as_ref().and_then(|s| s.halted.clone());
        egui::Panel::top("bar").show(root, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading(RichText::new("society").color(Color32::from_rgb(235, 200, 130)));
                ui.separator();
                if let Some(s) = &self.snapshot {
                    ui.label(RichText::new(format!("Day {} · Turn {}", s.day, s.turn)).strong());
                    ui.separator();
                    ui.label(format!("{} residents", s.population));
                    ui.separator();
                    ui.label(
                        RichText::new(format!("{} · {}", s.season, s.time_of_day))
                            .color(season_accent(&s.season)),
                    );
                    ui.separator();
                    ui.label(
                        RichText::new(&s.report.era_name)
                            .italics()
                            .color(Color32::from_rgb(210, 185, 140)),
                    );
                    ui.separator();
                }

                });
            ui.horizontal_wrapped(|ui| {
                    let halted_flag = halted.is_some();
                    if halted_flag && self.auto {
                        self.auto = false;
                        self.state.audit("observer_controls", 0, serde_json::json!({"auto": false, "cause": "halted"}));
                    }
                    if ui
                        .add_enabled(
                            !halted_flag && (self.auto || !self.busy),
                            egui::Button::new(if self.auto { "Pause" } else { "Simulate" }),
                        )
                        .clicked()
                    {
                        self.auto = !self.auto;
                        // Starting playback shows a turn immediately.
                        self.last_turn = Instant::now().checked_sub(playback_interval(self.speed)).expect("invariant: playback interval fits monotonic clock");
                        self.state.audit("observer_controls", 0, serde_json::json!({"auto": self.auto, "speed": self.speed, "cause": "observer"}));
                    }
                    if ui
                        .add_enabled(!halted_flag && !self.busy, egui::Button::new("+5 Turns"))
                        .clicked()
                    {
                        self.auto = false;
                        self.request_turn(5);
                    }
                    if ui
                        .add_enabled(!halted_flag && !self.busy, egui::Button::new("1 Turn"))
                        .clicked()
                    {
                        self.auto = false;
                        self.request_turn(1);
                    }
                    ui.add_enabled_ui(!halted_flag, |ui| {
                        let response = ui.add(
                            egui::Slider::new(&mut self.speed, 1.0..=100.0)
                                .text("Speed")
                                .suffix("×")
                                .integer()
                                .logarithmic(true),
                        ).on_hover_text("1× = one turn per second. Up to 100×, limited by save and simulation time.");
                        if response.changed() {
                            self.last_turn = Instant::now();
                        }
                        ui.label(RichText::new("1× = 1 turn / second").weak().small());
                    });
            });
            if let Some(s) = &self.snapshot {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("{} · {} °C", s.weather_kind, s.temperature_c))
                            .strong(),
                    );
                    ui.separator();
                    ui.label(format!("Harvest ×{:.2}", s.weather));
                    ui.separator();
                    ui.label(format!("Village morale {:.1}/4", s.village_morale));
                    ui.separator();
                    ui.label(
                        RichText::new(format!("Prosperity {:.0}/100", s.report.prosperity_score))
                            .color(Color32::from_rgb(155, 210, 165)),
                    );
                    if let Some(leader) = &s.report.leader {
                        ui.separator();
                        ui.label(
                            RichText::new(format!("{}: {}", leader.title, leader.name))
                                .color(Color32::from_rgb(230, 195, 125)),
                        );
                    }
                    if let Some(decree) = s.report.decrees.first() {
                        ui.separator();
                        ui.label(RichText::new(format!("Decree: {}", decree.title)).color(
                            if decree.urgent {
                                Color32::from_rgb(235, 155, 110)
                            } else {
                                Color32::from_rgb(175, 195, 225)
                            },
                        ));
                    }
                });
            }
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.tab, Tab::World, "World");
                ui.selectable_value(&mut self.tab, Tab::Council, "Council & Economy");
                ui.selectable_value(&mut self.tab, Tab::Feed, "Feed");
                ui.selectable_value(&mut self.tab, Tab::Inspector, "Inspector");
                ui.separator();
                ui.menu_button("Providence", |ui| {
                    ui.label(RichText::new("Village-wide interventions").weak().small());
                    if ui
                        .button("Ring Parish Bell (Gather at Market)")
                        .clicked()
                    {
                        self.trigger_intervention(VillageIntervention::RingBell);
                        ui.close();
                    }
                    if ui.button("Hold Grand Harvest Feast").clicked() {
                        self.trigger_intervention(VillageIntervention::HarvestFeast);
                        ui.close();
                    }
                    if ui
                        .button("Send Merchant Caravan (+Supplies & Coin)")
                        .clicked()
                    {
                        self.trigger_intervention(VillageIntervention::MerchantCaravan);
                        ui.close();
                    }
                    if ui
                        .button("Bless Shrine Stones (+Hope & Warmth)")
                        .clicked()
                    {
                        self.trigger_intervention(VillageIntervention::ShrineBlessing);
                        ui.close();
                    }
                    if ui
                        .button("Steep Parish Remedy (Heal Ailments)")
                        .clicked()
                    {
                        self.trigger_intervention(VillageIntervention::HerbalRemedy);
                        ui.close();
                    }
                });
                ui.separator();
                let (status, status_color) = match &halted {
                    Some(reason) => (format!("halted · {reason}"), Color32::from_rgb(200, 60, 60)),
                    None => (self.status.clone(), ui.visuals().weak_text_color()),
                };
                ui.add(egui::Label::new(RichText::new(status).color(status_color)).truncate());
                if let Some(fps) = self.frame_pacing.fps() {
                    ui.label(RichText::new(format!("{fps:.0} fps")).weak().small())
                        .on_hover_text("Observed UI frame cadence. Target: 120 fps; display refresh and GPU load can limit presentation.");
                }
            });
        });

        let alive_count = self
            .snapshot
            .as_ref()
            .map_or(0, |s| s.agents.iter().filter(|a| a.alive).count());
        if root.available_width() >= 1100.0 {
            egui::Panel::right("roster")
                .resizable(true)
                .default_size(285.0)
                .min_size(240.0)
                .max_size((root.available_width() - 816.0).max(240.0))
                .show(root, |ui| {
                    ui.heading(format!(
                        "Villagers {}/{}",
                        alive_count,
                        society_sim::POPULATION_CAP
                    ));
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.roster_filter, RosterFilter::All, "All");
                        ui.selectable_value(
                            &mut self.roster_filter,
                            RosterFilter::Living,
                            "Living",
                        );
                        ui.selectable_value(
                            &mut self.roster_filter,
                            RosterFilter::Distressed,
                            "At Risk",
                        );
                    });
                    ui.add(
                        egui::TextEdit::singleline(&mut self.roster_search)
                            .hint_text("Filter villager, role, or place…"),
                    );
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical()
                        .id_salt("roster_scroll")
                        .show(ui, |ui| {
                            if let Some(s) = &self.snapshot {
                                let needle = self.roster_search.trim().to_lowercase();
                                let mut visible = 0;
                                for a in &s.agents {
                                    match self.roster_filter {
                                        RosterFilter::Living if !a.alive => continue,
                                        RosterFilter::Distressed
                                            if !a.alive
                                                || (a.hunger < 2
                                                    && a.thirst < 2
                                                    && a.ailment.is_none()
                                                    && a.health >= 6) =>
                                        {
                                            continue;
                                        },
                                        _ => {},
                                    }
                                    if !needle.is_empty()
                                        && !a.name.to_lowercase().contains(&needle)
                                        && !a.role.id().to_lowercase().contains(&needle)
                                        && !a.place.title().to_lowercase().contains(&needle)
                                    {
                                        continue;
                                    }
                                    visible += 1;
                                    let selected =
                                        self.selected.as_deref() == Some(a.name.as_str());
                                    ui.group(|ui| {
                                        ui.set_min_width(ui.available_width());
                                        let label = format!(
                                            "{}{} · {}",
                                            a.name,
                                            gen_marker(a.generation),
                                            humanize(a.role.id())
                                        );
                                        let text = if a.alive {
                                            RichText::new(label)
                                                .strong()
                                                .color(role_color(a.role.id()))
                                        } else {
                                            RichText::new(format!("{label} · dead"))
                                                .strikethrough()
                                                .weak()
                                        };
                                        if ui.selectable_label(selected, text).clicked() {
                                            self.selected = Some(a.name.clone());
                                            self.tab = Tab::Inspector;
                                        }
                                        ui.label(
                                            RichText::new(format!(
                                                "{} · {} · {} coin",
                                                a.place.title(),
                                                humanize(a.mood.id()),
                                                a.coin
                                            ))
                                            .small(),
                                        );
                                        if a.alive && !a.current_goal.is_empty() {
                                            ui.label(
                                                RichText::new(format!("Goal: {}", a.current_goal))
                                                    .italics()
                                                    .small()
                                                    .weak(),
                                            );
                                        }
                                        ui.label(
                                            RichText::new(format!(
                                                "Food {} · Water {} · Health {}/10",
                                                a.food, a.water, a.health
                                            ))
                                            .small(),
                                        );
                                        ui.label(
                                            RichText::new(format!(
                                                "Hunger {}/3 · Thirst {}/3",
                                                a.hunger, a.thirst
                                            ))
                                            .small()
                                            .color(
                                                if a.alive && (a.hunger >= 2 || a.thirst >= 2) {
                                                    Color32::from_rgb(230, 140, 95)
                                                } else {
                                                    ui.visuals().weak_text_color()
                                                },
                                            ),
                                        );
                                        if let Some(ailment) = a.ailment {
                                            ui.label(
                                                RichText::new(humanize(ailment.id()))
                                                    .color(Color32::from_rgb(230, 140, 95)),
                                            );
                                        }
                                    });
                                }
                                if visible == 0 {
                                    ui.label("No villagers match these filters.");
                                    if ui.button("Clear villager filters").clicked() {
                                        self.roster_search.clear();
                                        self.roster_filter = RosterFilter::All;
                                    }
                                }
                            }
                        });
                });
        }

        egui::CentralPanel::default().show(root, |ui| match self.tab {
            Tab::World => self.draw_map(ui),
            Tab::Council => self.draw_council(ui),
            Tab::Feed => self.draw_feed(ui),
            Tab::Inspector => self.draw_inspector(ui),
        });

        let animating = self.tab == Tab::World && self.motion.values().any(Motion::is_moving);
        let repaint_after = if self.auto || self.busy || animating {
            // Continuous redraw lets vsync pace the native renderer. Sleeping
            // for 8.33ms *after* rendering can miss every other 120Hz refresh.
            Duration::ZERO
        } else {
            Duration::from_millis(250)
        };
        ctx.request_repaint_after(repaint_after);
    }
}

impl App {
    fn draw_map(&mut self, ui: &mut egui::Ui) {
        let ring_height = (ui.available_height() - 100.0).clamp(340.0, 540.0);
        egui::ScrollArea::vertical()
            .id_salt("world_scroll")
            .show(ui, |ui| {
                if let Some(s) = &self.snapshot {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(&s.report.daily_phase)
                                .strong()
                                .color(Color32::from_rgb(230, 200, 135)),
                        );
                        ui.label(RichText::new("·").weak());
                        ui.label(RichText::new(&s.report.daily_detail).weak().small());
                    });
                }
                ui.label(
                    RichText::new(
                        "Click a villager to inspect. Scroll down for buildings and stockpiles.",
                    )
                    .weak()
                    .small(),
                );
                ui.add_space(8.0);
                self.draw_ring(ui, ring_height);
                self.draw_buildings(ui);
                self.draw_wards(ui);
                self.draw_stockpiles(ui);
                self.draw_world_cards(ui);
            });
    }

    fn draw_buildings(&self, ui: &mut egui::Ui) {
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

    fn draw_wards(&self, ui: &mut egui::Ui) {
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

    fn draw_stockpiles(&self, ui: &mut egui::Ui) {
        let Some(s) = &self.snapshot else {
            return;
        };
        ui.heading("Village stockpiles");
        ui.label(
            RichText::new(
                "Stores at each place; carried supplies are listed in each villager's inspector.",
            )
            .weak()
            .small(),
        );
        egui::ScrollArea::horizontal()
            .id_salt("stockpiles_scroll")
            .show(ui, |ui| {
                egui::Grid::new("stockpiles")
                    .striped(true)
                    .min_col_width(43.0)
                    .show(ui, |ui| {
                        for title in [
                            "Place",
                            "Food",
                            "Water",
                            "Wood",
                            "Herbs",
                            "Tools",
                            "Coin",
                            "Condition",
                            "Hearth",
                            "Fertility",
                            "Owner",
                        ] {
                            ui.strong(title);
                        }
                        ui.end_row();
                        for p in &s.places {
                            ui.label(humanize(p.place.id()));
                            for n in [
                                p.state.food,
                                p.state.water,
                                p.state.wood,
                                p.state.herbs,
                                p.state.tools,
                                p.state.coin,
                            ] {
                                ui.label(n.to_string());
                            }
                            ui.label(format!("{}/5", p.state.condition));
                            ui.label(if p.state.hearth_lit { "Lit" } else { "Unlit" });
                            ui.label(format!("×{:.2}", p.state.fertility));
                            ui.label(p.state.owner.as_deref().unwrap_or("Communal"));
                            ui.end_row();
                        }
                    });
            });
    }

    fn draw_ring(&mut self, ui: &mut egui::Ui, height: f32) {
        // Fill the panel: the ring looks wrong in a corner of a large window,
        // and a hand-placed layout should still fit the frame.
        let w = ui.available_width();
        let h = height;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        let sx = rect.width() / MAP_W;
        // Reserve room around the ring for villagers and their labels.
        let to_screen = |p: egui::Pos2| {
            egui::pos2(
                (p.x / MAP_W).mul_add(rect.width() - 140.0, rect.left() + 70.0),
                (p.y / MAP_H).mul_add(rect.height() - 130.0, rect.top() + 65.0),
            )
        };

        // Atmospheric canvas backdrop tinted by season and time of day.
        let (sky_bg, border_tint) = self.snapshot.as_ref().map_or_else(
            || (Color32::from_rgb(20, 24, 30), Color32::from_gray(70)),
            |s| canvas_atmosphere(&s.season, &s.time_of_day),
        );
        let sky_bg = animated_color(ui.ctx(), "sky", sky_bg);
        let border_tint = animated_color(ui.ctx(), "sky_border", border_tint);
        painter.rect_filled(rect, 10.0, sky_bg);
        painter.rect_stroke(
            rect,
            10.0,
            egui::Stroke::new(1.0, border_tint),
            egui::StrokeKind::Inside,
        );

        // Subtle central Village Commons plaza circle & compass paths.
        let commons_center = to_screen(egui::pos2(0.50 * MAP_W, 0.50 * MAP_H));
        painter.circle_filled(
            commons_center,
            38.0 * sx.min(1.3),
            Color32::from_rgba_unmultiplied(180, 155, 110, 16),
        );
        painter.circle_stroke(
            commons_center,
            38.0 * sx.min(1.3),
            egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(190, 165, 120, 40)),
        );
        painter.text(
            commons_center,
            egui::Align2::CENTER_CENTER,
            "Parish\nCommons",
            egui::FontId::proportional(10.5),
            Color32::from_rgba_unmultiplied(200, 185, 150, 95),
        );

        // Spokes from the commons & perimeter cobblestone ring.
        for id in [
            "granary", "market", "well", "hut", "shrine", "woods", "field",
        ] {
            painter.line_segment(
                [commons_center, to_screen(fixed_place_pos(id))],
                egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(120, 115, 100, 45)),
            );
        }
        for (a, b) in EDGES {
            let pa = to_screen(fixed_place_pos(a));
            let pb = to_screen(fixed_place_pos(b));
            painter.line_segment(
                [pa, pb],
                egui::Stroke::new(4.0, Color32::from_rgba_unmultiplied(45, 42, 36, 180)),
            );
            painter.line_segment(
                [pa, pb],
                egui::Stroke::new(1.6, Color32::from_rgb(135, 125, 105)),
            );
        }

        if let Some(s) = &self.snapshot {
            // Weather particle overlay (rain streaks, snow crystals, or sun motes).
            draw_weather_overlay(&painter, rect, &s.weather_kind, ui.input(|i| i.time));

            for p in &s.places {
                let center = to_screen(fixed_place_pos(p.place.id()));
                let node_rect = egui::Rect::from_center_size(center, egui::vec2(142.0, 54.0));
                if p.state.hearth_lit {
                    painter.rect_filled(
                        node_rect.expand(4.0),
                        11.0,
                        Color32::from_rgba_unmultiplied(240, 155, 65, 38),
                    );
                }
                let is_sel_place = self.selected_place.as_deref() == Some(p.place.id());
                painter.rect_filled(node_rect, 8.0, place_card_fill(p.place.id(), is_sel_place));
                painter.rect_stroke(
                    node_rect,
                    8.0,
                    egui::Stroke::new(
                        if is_sel_place { 2.0 } else { 1.2 },
                        if p.state.hearth_lit {
                            Color32::from_rgb(235, 165, 85)
                        } else if p.state.condition <= 2 {
                            Color32::from_rgb(210, 95, 80)
                        } else {
                            Color32::from_rgb(115, 125, 140)
                        },
                    ),
                    egui::StrokeKind::Inside,
                );
                painter.text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    format!(
                        "{}{}{}\n{} food · {} water · {}/5",
                        humanize(p.place.id()),
                        if p.state.hearth_lit { " · lit" } else { "" },
                        if p.completed_buildings == 0 && p.site.is_none() {
                            String::new()
                        } else {
                            format!(" · {} built", p.completed_buildings)
                        },
                        p.state.food,
                        p.state.water,
                        p.state.condition
                    ),
                    egui::FontId::proportional(11.5),
                    Color32::from_gray(232),
                );
                if ui
                    .interact(
                        node_rect,
                        ui.scope_id().with(("place", p.place.id())),
                        egui::Sense::click_and_drag(),
                    )
                    .on_hover_text(format!(
                    "{}\n{}\nCondition {}/5 · Fertility ×{:.2}\nHearth {} · Owner {}\nPresent: {}",
                    p.place.title(),
                    inventory_text(
                        p.state.food,
                        p.state.water,
                        p.state.wood,
                        p.state.herbs,
                        p.state.tools,
                        p.state.coin
                    ),
                    p.state.condition,
                    p.state.fertility,
                    if p.state.hearth_lit { "lit" } else { "unlit" },
                    p.state.owner.as_deref().unwrap_or("communal"),
                    p.present.join(", ")
                ))
                    .clicked()
                {
                    self.selected_place = Some(p.place.id().to_owned());
                }
            }
            let now = ui.input(|i| i.time);
            if self
                .ring_layout
                .as_ref()
                .is_none_or(|layout| layout.rect != rect)
            {
                let mut occupied: Vec<_> = s
                    .places
                    .iter()
                    .map(|p| {
                        egui::Rect::from_center_size(
                            to_screen(fixed_place_pos(p.place.id())),
                            egui::vec2(158.0, 70.0),
                        )
                    })
                    .collect();
                let mut slots = BTreeMap::new();
                for p in &s.places {
                    let center = to_screen(fixed_place_pos(p.place.id()));
                    let n = p.present.len().max(1) as f32;
                    for (i, name) in p.present.iter().enumerate() {
                        let angle = (i as f32 / n)
                            .mul_add(std::f32::consts::TAU, -std::f32::consts::FRAC_PI_2);
                        let preferred = center + egui::vec2(angle.cos(), angle.sin()) * 72.0;
                        let galley = painter.layout_no_wrap(
                            name.clone(),
                            egui::FontId::proportional(11.5),
                            Color32::from_gray(235),
                        );
                        if let Some(slot) = villager_slot(
                            rect.shrink(7.0_f32.mul_add(sx.min(1.5), 22.0)),
                            preferred,
                            egui::vec2(galley.size().x + 38.0, 30.0),
                            &occupied,
                        ) {
                            occupied.push(slot.expand(4.0));
                            slots.insert(name.clone(), slot);
                        }
                    }
                }
                self.motion.retain(|name, _| slots.contains_key(name));
                for (name, slot) in &slots {
                    self.motion
                        .entry(name.clone())
                        .or_insert_with(|| Motion::new(slot.min, now))
                        .retarget(slot.min, now);
                }
                self.ring_layout = Some(RingLayout { rect, slots });
            }
            // Draw every villager after the buildings so a neighbouring place
            // cannot paint over their marker or name.
            for p in &s.places {
                let dot = 7.0 * sx.min(1.5);
                for name in &p.present {
                    let galley = painter.layout_no_wrap(
                        name.clone(),
                        egui::FontId::proportional(11.5),
                        Color32::from_gray(235),
                    );
                    let Some(target_slot) = self
                        .ring_layout
                        .as_ref()
                        .and_then(|l| l.slots.get(name))
                        .copied()
                    else {
                        continue;
                    };
                    let motion = self
                        .motion
                        .get_mut(name)
                        .expect("invariant: each ring slot has motion");
                    let response = playback_interval(self.speed)
                        .as_secs_f32()
                        .clamp(0.08, 0.22);
                    motion.advance(now, response);
                    let slot = target_slot.translate(motion.position - target_slot.min);
                    let pos = egui::pos2(slot.left() + 14.0, slot.center().y);
                    let agent_view = s.agents.iter().find(|a| a.name == *name);
                    let hover_summary = agent_view.map_or_else(
                        || format!("Inspect {name}"),
                        |av| {
                            format!(
                                "Inspect {} ({})\nMood: {} · Health {}/10\nGoal: {}",
                                av.name,
                                humanize(av.role.id()),
                                humanize(av.mood.id()),
                                av.health,
                                if av.current_goal.is_empty() {
                                    "none"
                                } else {
                                    &av.current_goal
                                }
                            )
                        },
                    );
                    if ui
                        .interact(
                            slot,
                            ui.scope_id().with(("villager", name)),
                            egui::Sense::click(),
                        )
                        .on_hover_text(hover_summary)
                        .clicked()
                    {
                        self.selected = Some(name.clone());
                        self.tab = Tab::Inspector;
                    }
                    let selected = self.selected.as_deref() == Some(name.as_str());
                    if selected {
                        painter.circle_filled(pos, dot + 4.0, ui.visuals().selection.bg_fill);
                        painter.circle_stroke(
                            pos,
                            dot + 4.0,
                            egui::Stroke::new(2.0, ui.visuals().selection.stroke.color),
                        );
                    }
                    let fill_col = if selected {
                        Color32::from_rgb(245, 235, 200)
                    } else if let Some(av) = agent_view {
                        role_color(av.role.id())
                    } else {
                        Color32::from_rgb(90, 160, 220)
                    };
                    painter.circle_filled(pos, dot, fill_col);
                    if let Some(av) = agent_view {
                        if av.ailment.is_some() || av.hunger >= 2 || av.thirst >= 2 {
                            painter.circle_stroke(
                                pos,
                                dot + 2.5,
                                egui::Stroke::new(1.5, Color32::from_rgb(235, 110, 85)),
                            );
                        }
                    }
                    let lp = egui::pos2(pos.x + 17.0, galley.size().y.mul_add(-0.5, pos.y));
                    let bg = egui::Rect::from_min_size(
                        lp - egui::vec2(4.0, 1.0),
                        galley.size() + egui::vec2(8.0, 2.0),
                    );
                    let bg_fill = if selected {
                        ui.visuals().selection.bg_fill
                    } else {
                        Color32::from_rgb(18, 18, 22)
                    };
                    painter.rect_filled(bg, 4.0, bg_fill);
                    painter.galley(
                        lp,
                        galley,
                        if selected {
                            ui.visuals().selection.stroke.color
                        } else {
                            Color32::from_gray(215)
                        },
                    );
                }
            }
        }

        ui.add_space(10.0);
        ui.label(
            RichText::new("Hover a place for its stockpiles. Click a villager to inspect. All resources and buildings are listed below.")
                .weak()
                .small(),
        );
    }

    fn draw_world_cards(&mut self, ui: &mut egui::Ui) {
        let Some(s) = &self.snapshot else {
            return;
        };
        ui.add_space(10.0);
        ui.separator();
        responsive_columns(
            ui,
            |ui| {
                ui.heading("Active Parish Decrees");
                for d in &s.report.decrees {
                    ui.group(|ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(&d.title);
                            ui.label(RichText::new(format!("[{}]", d.domain)).small().color(
                                if d.urgent {
                                    Color32::from_rgb(235, 145, 105)
                                } else {
                                    Color32::from_rgb(150, 195, 230)
                                },
                            ));
                        });
                        ui.label(RichText::new(&d.summary).small());
                    });
                }
            },
            |ui| {
                ui.heading("Live Voices Around the Commons");
                let recent_speeches: Vec<&Event> = s
                    .events
                    .iter()
                    .rev()
                    .filter(|e| !e.text.is_empty())
                    .take(4)
                    .collect();
                if recent_speeches.is_empty() {
                    ui.label(RichText::new("Quiet across the village green.").weak());
                }
                for ev in recent_speeches {
                    ui.group(|ui| {
                        let (_, col) = event_style(ev.kind);
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .selectable_label(false, RichText::new(ev.actor.as_str()).strong())
                                .clicked()
                                && s.agents.iter().any(|a| a.name == ev.actor.as_str())
                            {
                                self.selected = Some(ev.actor.to_string());
                                self.tab = Tab::Inspector;
                            }
                            ui.label(
                                RichText::new(format!("@ {} · turn {}", ev.place.title(), ev.turn))
                                    .small()
                                    .color(col),
                            );
                        });
                        ui.label(RichText::new(ev.text.as_str()).small());
                    });
                }
            },
        );
    }

    fn draw_council(&mut self, ui: &mut egui::Ui) {
        let mut inscribe = false;
        let Some(s) = &self.snapshot else {
            return;
        };
        egui::ScrollArea::vertical()
            .id_salt("council_scroll")
            .show(ui, |ui| {
                ui.heading(format!("Parish Council & Economy · {}", s.report.era_name));
                ui.label(
                    RichText::new(format!(
                        "{} · {}",
                        s.report.daily_phase, s.report.daily_detail
                    ))
                    .weak(),
                );
                ui.add_space(6.0);

                responsive_columns(
                    ui,
                    |ui| {
                        ui.group(|ui| {
                            ui.heading("Civic Leadership & Decrees");
                            if let Some(l) = &s.report.leader {
                                ui.horizontal_wrapped(|ui| {
                                    ui.strong(format!("{}:", l.title));
                                    if ui.selectable_label(false, &l.name).clicked() {
                                        self.selected = Some(l.name.clone());
                                        self.tab = Tab::Inspector;
                                    }
                                    ui.label(
                                        RichText::new(format!(
                                            "({}) · Mandate {:.1}/4.0",
                                            l.role, l.support
                                        ))
                                        .weak(),
                                    );
                                });
                            }
                            ui.add_space(4.0);
                            for d in &s.report.decrees {
                                ui.label(
                                    RichText::new(format!("• {} ({})", d.title, d.domain)).strong(),
                                );
                                ui.label(RichText::new(&d.summary).small().weak());
                            }
                        });
                    },
                    |ui| {
                        ui.group(|ui| {
                            ui.heading("Market Exchange & Scarcity Index");
                            ui.label(
                                RichText::new(format!(
                                    "Prosperity {:.1}/100 · Coin Gini {:.2}",
                                    s.report.prosperity_score, s.report.gini_coin
                                ))
                                .small()
                                .weak(),
                            );
                            egui::ScrollArea::horizontal()
                                .id_salt("market_quotes_scroll")
                                .show(ui, |ui| {
                                    egui::Grid::new("market_quotes_grid").striped(true).show(
                                        ui,
                                        |ui| {
                                            for h in [
                                                "Good", "Stores", "Carried", "Total", "Price",
                                                "Market",
                                            ] {
                                                ui.strong(h);
                                            }
                                            ui.end_row();
                                            for q in &s.report.commodities {
                                                ui.label(q.name);
                                                ui.label(q.stockpile.to_string());
                                                ui.label(q.carried.to_string());
                                                ui.label(q.total.to_string());
                                                ui.label(format!("{:.1} c", q.price_coin));
                                                let col = match q.status {
                                                    "Scarcity" => Color32::from_rgb(230, 125, 100),
                                                    "Surplus" => Color32::from_rgb(145, 210, 160),
                                                    _ => Color32::from_gray(200),
                                                };
                                                ui.colored_label(col, q.status);
                                                ui.end_row();
                                            }
                                        },
                                    );
                                });
                        });
                    },
                );

                ui.add_space(8.0);
                responsive_columns(
                    ui,
                    |ui| {
                        ui.group(|ui| {
                            ui.heading("Households & Hearths");
                            for hh in &s.report.households {
                                ui.group(|ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.strong(&hh.title);
                                        ui.label(
                                            RichText::new(format!(
                                                "· {} · Worth {} · Rations {}",
                                                hh.hearth_place, hh.wealth, hh.food
                                            ))
                                            .small()
                                            .weak(),
                                        );
                                    });
                                    ui.label(
                                        RichText::new(format!(
                                            "Members: {}",
                                            hh.members.join(", ")
                                        ))
                                        .small(),
                                    );
                                    ui.label(RichText::new(&hh.tradition).small().italics().weak());
                                });
                            }
                        });
                    },
                    |ui| {
                        ui.group(|ui| {
                            ui.heading("Village Factions & Feuds");
                            for f in &s.report.factions {
                                ui.group(|ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.strong(&f.name);
                                        ui.label(
                                            RichText::new(format!(
                                                "cohesion {:.0}%",
                                                f.cohesion * 100.0
                                            ))
                                            .small()
                                            .weak(),
                                        );
                                    });
                                    ui.label(RichText::new(&f.ethos).small().weak());
                                    ui.label(
                                        RichText::new(f.members.join(", "))
                                            .small()
                                            .color(Color32::from_rgb(215, 195, 145)),
                                    );
                                });
                            }
                            if !s.report.feuds.is_empty() {
                                ui.add_space(4.0);
                                ui.strong("Active Grudges & Tensions");
                                for feud in &s.report.feuds {
                                    ui.colored_label(
                                        Color32::from_rgb(230, 140, 120),
                                        format!(
                                            "⚔ {} ↔ {} (Grudge {:.1}/4 · {})",
                                            feud.a, feud.b, feud.grudge, feud.reason
                                        ),
                                    );
                                }
                            }
                        });
                    },
                );

                ui.add_space(8.0);
                responsive_columns(
                    ui,
                    |ui| {
                        ui.group(|ui| {
                            ui.heading("Rumor Mill & Parish Oaths");
                            if s.report.rumors.is_empty() {
                                ui.label(
                                    RichText::new("No active rumors or oaths recorded.").weak(),
                                );
                            }
                            for r in &s.report.rumors {
                                ui.label(format!(
                                    "[{}] {} → {}: {} (turn {})",
                                    r.kind, r.speaker, r.subject, r.text, r.turn
                                ));
                            }
                        });
                    },
                    |ui| {
                        ui.group(|ui| {
                            ui.heading("Memorial Roll & Chronicle Inscription");
                            if s.report.memorials.is_empty() {
                                ui.label(
                                    RichText::new("No villagers have perished since the founding.")
                                        .weak(),
                                );
                            } else {
                                for m in &s.report.memorials {
                                    ui.label(format!(
                                        "✝ {}{} ({}), {} at turn {}",
                                        m.name,
                                        gen_marker(m.generation),
                                        m.role,
                                        m.cause,
                                        m.turn
                                    ));
                                }
                            }
                            ui.separator();
                            ui.label(RichText::new("Inscribe a parish chronicle event:").small());
                            ui.horizontal_wrapped(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.custom_event_text)
                                        .desired_width((ui.available_width() - 85.0).max(80.0))
                                        .hint_text("e.g. A shooting star crossed the Shrine…"),
                                );
                                if ui.button("Inscribe").clicked() {
                                    inscribe = true;
                                }
                            });
                        });
                    },
                );
            });
        if inscribe {
            self.inject_custom_chronicle();
        }
    }

    fn draw_feed(&mut self, ui: &mut egui::Ui) {
        let Some(s) = &self.snapshot else {
            return;
        };
        if self.turns.is_empty() && s.events.is_empty() {
            ui.label("No village events yet. Run or step to begin.");
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Recent village history · saved events survive a restart")
                    .weak()
                    .small(),
            );
            ui.separator();
            ui.selectable_value(&mut self.feed_filter, FeedFilter::All, "All");
            ui.selectable_value(&mut self.feed_filter, FeedFilter::Social, "Social & Bonds");
            ui.selectable_value(&mut self.feed_filter, FeedFilter::Economy, "Work & Trade");
            ui.selectable_value(
                &mut self.feed_filter,
                FeedFilter::Crisis,
                "Conflict & Death",
            );
            ui.selectable_value(&mut self.feed_filter, FeedFilter::Sacred, "Sacred & Civic");
            ui.add(
                egui::TextEdit::singleline(&mut self.feed_search)
                    .desired_width(160.0)
                    .hint_text("Search feed…"),
            );
        });
        // Merge the saved event history with this session's turn records.
        // A restart no longer hides crafting, healing, trade, prayer, or bonds.
        let turns: BTreeSet<u64> = s
            .events
            .iter()
            .map(|e| e.turn)
            .chain(self.turns.iter().map(|r| r.turn))
            .collect();
        let needle = self.feed_search.trim().to_lowercase();
        let key = (
            ui.available_width(),
            ui.ctx().pixels_per_point(),
            self.feed_filter,
            needle.clone(),
        );
        if self.feed_layout_key.as_ref() != Some(&key) {
            self.feed_heights.clear();
            self.feed_layout_key = Some(key);
        }
        self.feed_heights.retain(|turn, _| turns.contains(turn));
        let mut visible = 0;
        egui::ScrollArea::vertical()
            .id_salt("feed_scroll")
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for turn in turns {
                    let top = ui.next_widget_position();
                    if let Some(&(height, count)) = self.feed_heights.get(&turn) {
                        let bounds = egui::Rect::from_min_size(
                            top,
                            egui::vec2(ui.available_width(), height),
                        );
                        if !ui.is_rect_visible(bounds.expand(100.0)) {
                            ui.add_space(height);
                            visible += count;
                            continue;
                        }
                    }
                    let rec = self.turns.iter().find(|r| r.turn == turn);
                    let events: Vec<_> = s
                        .events
                        .iter()
                        .filter(|e| {
                            e.turn == turn
                                && matches_feed_filter(e.kind, self.feed_filter)
                                && (needle.is_empty()
                                    || e.actor.to_lowercase().contains(&needle)
                                    || e.text.to_lowercase().contains(&needle)
                                    || e.action.to_lowercase().contains(&needle))
                        })
                        .collect();
                    let actions: Vec<_> = rec
                        .into_iter()
                        .flat_map(|r| &r.agents)
                        .filter(|a| {
                            self.feed_filter == FeedFilter::All
                                && (needle.is_empty()
                                    || format!(
                                        "{} {} {} {} {}",
                                        a.name,
                                        humanize(&a.action),
                                        a.say,
                                        a.note.as_deref().unwrap_or(""),
                                        if a.accepted { "Accepted" } else { "Rejected" }
                                    )
                                    .to_lowercase()
                                    .contains(&needle))
                                && !s.events.iter().any(|e| {
                                    e.turn == turn && e.actor == a.name && e.action == a.action
                                })
                        })
                        .collect();
                    if events.is_empty() && actions.is_empty() {
                        self.feed_heights.insert(turn, (0.0, 0));
                        continue;
                    }
                    let previous_visible = visible;
                    ui.push_id(turn, |ui| {
                        let mut turn_visible = false;
                        for e in events {
                            if !turn_visible {
                                day_divider(ui, &format!("turn {turn}"));
                                turn_visible = true;
                            }
                            visible += 1;
                            let (label, color) = event_style(e.kind);
                            ui.horizontal_wrapped(|ui| {
                                if ui
                                    .selectable_label(
                                        false,
                                        RichText::new(e.actor.as_str()).strong(),
                                    )
                                    .clicked()
                                    && s.agents.iter().any(|a| a.name == e.actor.as_str())
                                {
                                    self.selected = Some(e.actor.to_string());
                                    self.tab = Tab::Inspector;
                                }
                                ui.label(
                                    RichText::new(format!(
                                        "{label} · {} · {}",
                                        humanize(&e.action),
                                        e.place.title()
                                    ))
                                    .color(color),
                                );
                            });
                            if !e.text.is_empty() {
                                ui.label(e.text.as_str());
                            }
                            if let Some(a) = rec.and_then(|r| {
                                r.agents.iter().find(|a| {
                                    (a.name.as_str(), a.action.as_str())
                                        == (e.actor.as_str(), e.action.as_str())
                                })
                            }) {
                                ui.label(RichText::new(turn_meta(a)).weak().small());
                                if let Some(note) = &a.note {
                                    ui.label(RichText::new(note).small().color(color));
                                }
                            } else if let Some(social) = &e.social {
                                ui.label(
                                    RichText::new(format!(
                                        "Social {} · intensity {}",
                                        humanize(social),
                                        fmt(e.intensity)
                                    ))
                                    .weak()
                                    .small(),
                                );
                            }
                            ui.add_space(6.0);
                        }
                        // Rejected actions do not always emit events.
                        for a in actions {
                            if !turn_visible {
                                day_divider(ui, &format!("turn {turn}"));
                                turn_visible = true;
                            }
                            visible += 1;
                            ui.label(format!(
                                "{} · {} · {}",
                                a.name,
                                humanize(&a.action),
                                if a.accepted { "Accepted" } else { "Rejected" }
                            ));
                            // This row has no metadata line, but the turn's
                            // labels still belong to it.
                            if let Some(labels) = turn_labels(a) {
                                ui.label(RichText::new(labels).weak().small());
                            }
                            match turn_words(a) {
                                TurnWords::Spoken { say, note } => {
                                    ui.label(say);
                                    if let Some(note) = note {
                                        ui.label(RichText::new(note).weak().small());
                                    }
                                },
                                TurnWords::Silent { note } => {
                                    ui.label(RichText::new(note).weak().small());
                                },
                                TurnWords::Nothing => {},
                            }
                        }
                    });
                    self.feed_heights.insert(
                        turn,
                        (
                            ui.next_widget_position().y - top.y,
                            visible - previous_visible,
                        ),
                    );
                }
                if visible == 0 {
                    ui.label("No events match these filters.");
                    if ui.button("Clear feed filters").clicked() {
                        self.feed_search.clear();
                        self.feed_filter = FeedFilter::All;
                    }
                }
            });
    }

    fn draw_fact_page(&self, ui: &mut egui::Ui, name: &str) {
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

    fn draw_inspector(&self, ui: &mut egui::Ui) {
        let Some(insp) = &self.inspector else {
            ui.label("Select a villager from the roster or the map.");
            return;
        };
        let Some(s) = &self.snapshot else {
            return;
        };
        let Some(a) = s.agents.iter().find(|a| a.name == insp.name) else {
            return;
        };
        ui.heading(format!("{} · {}", a.name, humanize(a.role.id())));
        ui.label(RichText::new(&insp.persona).weak());
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt(("inspector_scroll", &a.name))
            .show(ui, |ui| {
                if !a.alive {
                    let death = a.death.as_ref().map_or_else(
                        || "dead".into(),
                        |d| format!("{} at turn {}", d.cause, d.turn),
                    );
                    ui.colored_label(
                        Color32::from_rgb(230, 130, 120),
                        format!("Deceased · {death}"),
                    );
                }
                ui.horizontal_wrapped(|ui| {
                    ui.strong(a.place.title());
                    ui.label(format!("Mood: {}", humanize(a.mood.id())));
                    ui.label(format!("Standing: {:.1}/4", a.standing));
                });
                let lineage = if a.parents.is_empty() {
                    format!(
                        "Generation {} · founder · age {} turns",
                        a.generation,
                        s.turn.saturating_sub(a.born_turn)
                    )
                } else {
                    format!(
                        "Generation {} · born turn {} · child of {}",
                        a.generation,
                        a.born_turn,
                        a.parents.join(" and ")
                    )
                };
                ui.label(RichText::new(lineage).weak());
                if let Some(partner) = &a.partner {
                    ui.label(format!("Partner: {partner}"));
                }
                ui.add_space(8.0);
                ui.strong("Current goal");
                ui.label(if a.current_goal.is_empty() {
                    "No goal recorded yet."
                } else {
                    &a.current_goal
                });
                ui.add_space(8.0);
                ui.strong("Vitals & outlook");
                if let Some(ailment) = a.ailment {
                    ui.colored_label(
                        Color32::from_rgb(230, 140, 95),
                        format!("Ailment: {}", humanize(ailment.id())),
                    );
                } else {
                    ui.label("Ailment: none");
                }
                let width = ((ui.available_width() - 24.0) / 3.0).max(100.0);
                egui::Grid::new("vitals_grid")
                    .num_columns(3)
                    .spacing([8.0, 6.0])
                    .show(ui, |ui| {
                        for (i, (name, value, max, danger)) in [
                            ("Health", f32::from(a.health), 10.0, a.health < 5),
                            ("Energy", f32::from(a.energy), 10.0, a.energy <= 2),
                            ("Warmth", f32::from(a.warmth), 4.0, a.warmth <= 1),
                            ("Hunger", f32::from(a.hunger), 3.0, a.hunger >= 2),
                            ("Thirst", f32::from(a.thirst), 3.0, a.thirst >= 2),
                            ("Stress", a.stress, 4.0, a.stress >= 2.8),
                            ("Hope", a.hope, 4.0, false),
                            ("Devotion", a.devotion, 4.0, false),
                            ("Standing", a.standing, 4.0, false),
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            let mut bar = egui::ProgressBar::new((value / max).clamp(0.0, 1.0))
                                .desired_width(width)
                                .text(format!("{name} {value:.1}/{max:.0}"));
                            if danger {
                                bar = bar.fill(Color32::from_rgb(185, 90, 65));
                            }
                            ui.add(bar);
                            if i % 3 == 2 {
                                ui.end_row();
                            }
                        }
                    });
                if a.starving_turns > 0 {
                    ui.label(format!("Consecutive starving turns: {}", a.starving_turns));
                }
                ui.add_space(8.0);
                ui.strong("Carried supplies");
                ui.horizontal_wrapped(|ui| {
                    for (label, n) in [
                        ("Food", a.food),
                        ("Water", a.water),
                        ("Wood", a.wood),
                        ("Herbs", a.herbs),
                        ("Tools", a.tools),
                        ("Coin", a.coin),
                    ] {
                        ui.label(format!("{label}: {n}"));
                    }
                });
                ui.add_space(8.0);
                ui.strong("Skills");
                ui.horizontal_wrapped(|ui| {
                    for (name, level) in [
                        ("Farming", a.skills.farming),
                        ("Forestry", a.skills.forestry),
                        ("Herbalism", a.skills.herbalism),
                        ("Craft", a.skills.craft),
                        ("Stewardship", a.skills.stewardship),
                        ("Counsel", a.skills.counsel),
                    ] {
                        ui.label(format!("{name} {level}/5"));
                    }
                });
                ui.add_space(8.0);
                ui.strong("Available actions");
                ui.horizontal_wrapped(|ui| {
                    if a.legal_actions.is_empty() {
                        ui.label("None");
                    }
                    for action in &a.legal_actions {
                        ui.label(RichText::new(humanize(action)).monospace().small());
                    }
                });
                ui.label(
                    RichText::new("Villagers choose their own actions when the simulation runs.")
                        .weak()
                        .small(),
                );
                if let Some(promise) = &a.promise {
                    ui.add_space(8.0);
                    ui.strong("Promise");
                    ui.label(format!(
                        "To {}: \"{}\" · turn {} · {}",
                        promise.to,
                        promise.text,
                        promise.made_turn,
                        match promise.kept {
                            Some(true) => "kept",
                            Some(false) => "broken",
                            None => "unresolved",
                        }
                    ));
                }
                ui.add_space(8.0);
                ui.strong("Relationships & trust");
                egui::ScrollArea::horizontal()
                    .id_salt("relations_scroll")
                    .show(ui, |ui| {
                        egui::Grid::new("relations_grid")
                            .striped(true)
                            .show(ui, |ui| {
                                for title in [
                                    "Villager",
                                    "Kinship",
                                    "Trust /4",
                                    "Affinity /4",
                                    "Respect /4",
                                    "Grudge /4",
                                ] {
                                    ui.strong(title);
                                }
                                ui.end_row();
                                let names: BTreeSet<&str> = a
                                    .trust
                                    .iter()
                                    .map(|(n, _)| n.as_str())
                                    .chain(a.relations.iter().map(|r| r.other.as_str()))
                                    .collect();
                                for name in names {
                                    let dead = s
                                        .agents
                                        .iter()
                                        .any(|other| other.name == name && !other.alive);
                                    ui.label(if dead {
                                        RichText::new(format!("{name} (dead)")).weak()
                                    } else {
                                        RichText::new(name)
                                    });
                                    let relation = a.relation_with(name);
                                    ui.label(relation.map_or_else(
                                        || "Unrecorded".into(),
                                        |r| humanize(r.kinship.id()),
                                    ));
                                    ui.label(format!("{:.1}", a.trust_of(name)));
                                    for value in [
                                        relation.map(|r| r.affinity),
                                        relation.map(|r| r.respect),
                                        relation.map(|r| r.grudge),
                                    ] {
                                        ui.label(
                                            value.map_or_else(
                                                || "none".into(),
                                                |v| format!("{v:.1}"),
                                            ),
                                        );
                                    }
                                    ui.end_row();
                                }
                            });
                    });
                ui.add_space(8.0);
                ui.strong("Memories");
                ui.label(
                    RichText::new(format!(
                        "Reflection budget used: {:.1}/{}",
                        a.reflection_poignancy,
                        society_sim::REFLECTION_BUDGET
                    ))
                    .weak()
                    .small(),
                );
                if a.memories.is_empty() {
                    ui.label("No memories recorded.");
                }
                for m in a.memories.iter().rev() {
                    ui.group(|ui| {
                        ui.label(if m.permanent {
                            RichText::new(&m.text).color(Color32::from_rgb(220, 150, 130))
                        } else {
                            RichText::new(&m.text)
                        });
                        ui.label(
                            RichText::new(format!(
                                "{} · turn {} · salience {:.2} · valence {:+.2}{}",
                                memory_kind(m.kind),
                                m.turn,
                                m.salience,
                                m.valence,
                                if m.permanent { " · permanent" } else { "" }
                            ))
                            .weak()
                            .small(),
                        );
                        ui.label(
                            RichText::new(format!(
                                "Retrieved {} times · last accessed turn {}{}",
                                m.accesses,
                                m.last_access,
                                if m.tags.is_empty() {
                                    String::new()
                                } else {
                                    format!(" · {}", m.tags.join(", "))
                                }
                            ))
                            .weak()
                            .small(),
                        );
                    });
                }
                egui::CollapsingHeader::new(format!("Beliefs ({})", a.beliefs.len())).show(
                    ui,
                    |ui| {
                        if a.beliefs.is_empty() {
                            ui.label("No observations recorded.");
                        }
                        for belief in &a.beliefs {
                            ui.label(format!(
                                "{} = {} · turn {} · {}",
                                belief.about,
                                belief.value,
                                belief.as_of_tick,
                                belief.source.as_deref().map_or_else(
                                    || "observed directly".into(),
                                    |n| format!("told by {n}")
                                )
                            ));
                        }
                    },
                );
                egui::CollapsingHeader::new(format!("Known facts ({})", a.fact_count))
                    .id_salt(("known_facts", &a.name))
                    .show(ui, |ui| self.draw_fact_page(ui, &a.name));
                egui::CollapsingHeader::new("Decision factors (last turn)")
                    .default_open(self.expand_factors)
                    .show(ui, |ui| {
                        if insp.factors.is_empty() {
                            ui.label(
                                RichText::new("no decision recorded this session")
                                    .weak()
                                    .small(),
                            );
                        } else {
                            for (term, contribution) in &insp.factors {
                                ui.label(format!("{term}: {contribution:.2}"));
                            }
                        }
                    });
            });
    }
}

/// Horizontal day-boundary divider with centered label.
/// Keep dashboard sections readable beside the roster at the minimum window size.
fn responsive_columns(
    ui: &mut egui::Ui,
    left: impl FnOnce(&mut egui::Ui),
    right: impl FnOnce(&mut egui::Ui),
) {
    if ui.available_width() < 1000.0 {
        left(ui);
        ui.add_space(8.0);
        right(ui);
    } else {
        ui.columns(2, |cols| {
            left(&mut cols[0]);
            right(&mut cols[1]);
        });
    }
}

/// Choose the nearest free complete marker/name rectangle, reserving place cards
/// and earlier villagers. Fixed scan order keeps screenshots stable between frames.
fn villager_slot(
    bounds: egui::Rect,
    preferred: egui::Pos2,
    size: egui::Vec2,
    occupied: &[egui::Rect],
) -> Option<egui::Rect> {
    let mut best = None;
    let mut distance = f32::INFINITY;
    let rows = ((bounds.height() - size.y) / 16.0).floor() as i32;
    let columns = ((bounds.width() - size.x) / 16.0).floor() as i32;
    for row in 0..=rows {
        let y = (row as f32).mul_add(16.0, bounds.top());
        for column in 0..=columns {
            let x = (column as f32).mul_add(16.0, bounds.left());
            let candidate = egui::Rect::from_min_size(egui::pos2(x, y), size);
            let d = candidate.center().distance_sq(preferred);
            if d < distance && occupied.iter().all(|r| !r.intersects(candidate)) {
                best = Some(candidate);
                distance = d;
            }
        }
    }
    best
}

fn day_divider(ui: &mut egui::Ui, text: &str) {
    let height = 20.0;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    let y = rect.center().y;
    painter.line_segment(
        [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
        egui::Stroke::new(1.0, Color32::from_gray(90)),
    );
    let font = egui::FontId::proportional(11.0);
    let galley = painter.layout_no_wrap(text.to_owned(), font, Color32::from_gray(150));
    let pad = egui::vec2(8.0, 2.0);
    let bg = egui::Rect::from_center_size(rect.center(), galley.size() + pad * 2.0);
    painter.rect_filled(bg, 4.0, ui.visuals().panel_fill);
    painter.galley(
        rect.center() - galley.size() * 0.5,
        galley,
        Color32::from_gray(150),
    );
}

/// Compact generation marker for the roster: founders are unmarked, children
/// carry `g<generation>` right after the name.
fn gen_marker(generation: u8) -> String {
    if generation == 0 {
        String::new()
    } else {
        format!(" g{generation}")
    }
}
/// Derive a short cause phrase from a death event's text.
fn death_cause(text: &str) -> String {
    let lower = text.to_lowercase();
    if lower.contains("starv") || lower.contains("hunger") || lower.contains("died of") {
        "starved".into()
    } else {
        "died".into()
    }
}

fn fmt(v: Option<f32>) -> String {
    v.map_or_else(|| "none".into(), |x| format!("{x:.2}"))
}

/// The per-turn metadata line: verdict and scores, then the turn's own
/// labels. Optional fields are omitted, not rendered blank, so a turn saved
/// before they existed still reads as one line.
#[must_use]
fn turn_meta(a: &AgentTurn) -> String {
    let base = format!(
        "{} · social {} · grounded {} · intensity {}",
        if a.accepted { "Accepted" } else { "Rejected" },
        humanize(&a.social),
        fmt(a.grounded),
        fmt(a.intensity)
    );
    match turn_labels(a) {
        Some(labels) => format!("{base} · {labels}"),
        None => base,
    }
}

/// The turn's labels: motive, register, addressee.
///
/// `why` is the policy's motive label, so the feed prints it. `register` and
/// `addressee` are derived in code. Absent fields are omitted rather than
/// rendered blank, which keeps a turn saved before they existed readable.
#[must_use]
fn turn_labels(a: &AgentTurn) -> Option<String> {
    let mut labels = Vec::new();
    if !a.why.trim().is_empty() {
        labels.push(format!("Motive: {}", a.why.trim()));
    }
    if let Some(register) = &a.register {
        labels.push(format!("Register: {register}"));
    }
    if let Some(addressee) = &a.addressee {
        labels.push(format!("To: {addressee}"));
    }
    if labels.is_empty() {
        None
    } else {
        Some(labels.join(" · "))
    }
}

/// What the feed prints for one turn's words.
///
/// A villager can be committed silent: she had nobody to address, so `say` is
/// empty while `note` explains why. An empty `say` must not become an empty
/// label. The note takes the line's place and keeps the muted style the note
/// already has, and the feed never prints both.
#[derive(Debug, PartialEq, Eq)]
enum TurnWords<'a> {
    /// The spoken line, with the note beneath it when the turn carried one.
    Spoken { say: &'a str, note: Option<&'a str> },
    /// A silent turn: the note replaces the missing line.
    Silent { note: &'a str },
    /// Neither words nor a reason to print.
    Nothing,
}

#[must_use]
fn turn_words(a: &AgentTurn) -> TurnWords<'_> {
    if a.say.trim().is_empty() {
        a.note
            .as_deref()
            .map_or(TurnWords::Nothing, |note| TurnWords::Silent { note })
    } else {
        TurnWords::Spoken {
            say: a.say.as_str(),
            note: a.note.as_deref(),
        }
    }
}

#[allow(dead_code, reason = "compile-time assertion only; never called")]
const fn _assert_state_send_sync() {
    const fn check<T: Send + Sync>() {}
    check::<AppState>();
    check::<Arc<AppState>>();
}

fn humanize(id: &str) -> String {
    let text = id.replace('_', " ").replace("go:", "Go to ");
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| format!("{}{}", c.to_uppercase(), chars.as_str()))
        .unwrap_or_default()
}

fn inventory_text(food: u32, water: u32, wood: u32, herbs: u32, tools: u32, coin: u32) -> String {
    format!(
        "Food {food} · Water {water} · Wood {wood} · Herbs {herbs} · Tools {tools} · Coin {coin}"
    )
}

const fn matches_feed_filter(kind: EventKind, filter: FeedFilter) -> bool {
    use EventKind::{
        Accusation, Betrayal, Birth, Bond, Confusion, Construction, Craft, Death, Divine, Harvest,
        Heal, Move, Prayer, Promise, Repair, Rest, Speech, System, Trade, Transfer,
    };
    match filter {
        FeedFilter::All => true,
        FeedFilter::Social => matches!(kind, Speech | Promise | Bond | Heal | Birth | Rest),
        FeedFilter::Economy => matches!(
            kind,
            Harvest | Transfer | Construction | Craft | Repair | Trade | Move
        ),
        FeedFilter::Crisis => matches!(kind, Betrayal | Accusation | Death | Confusion),
        FeedFilter::Sacred => matches!(kind, Divine | Prayer | System),
    }
}

fn role_color(role_id: &str) -> Color32 {
    match role_id {
        "steward" | "elder" => Color32::from_rgb(235, 195, 115),
        "farmer" => Color32::from_rgb(150, 210, 135),
        "herbalist" | "healer" => Color32::from_rgb(130, 215, 185),
        "woodcutter" | "forester" => Color32::from_rgb(185, 155, 115),
        "smith" | "builder" | "artisan" => Color32::from_rgb(215, 150, 110),
        _ => Color32::from_rgb(145, 185, 235),
    }
}

fn season_accent(season: &str) -> Color32 {
    match season.to_lowercase().as_str() {
        "spring" => Color32::from_rgb(155, 220, 155),
        "summer" => Color32::from_rgb(240, 210, 120),
        "autumn" => Color32::from_rgb(235, 160, 100),
        "winter" => Color32::from_rgb(160, 205, 245),
        _ => Color32::from_gray(210),
    }
}

fn canvas_atmosphere(season: &str, time_of_day: &str) -> (Color32, Color32) {
    let tod = time_of_day.to_lowercase();
    let base = if tod.contains("night") {
        Color32::from_rgb(13, 16, 26)
    } else if tod.contains("dawn") || tod.contains("dusk") || tod.contains("evening") {
        Color32::from_rgb(28, 23, 30)
    } else {
        match season.to_lowercase().as_str() {
            "winter" => Color32::from_rgb(22, 28, 36),
            "autumn" => Color32::from_rgb(27, 24, 22),
            _ => Color32::from_rgb(20, 27, 25),
        }
    };
    (base, season_accent(season))
}

fn place_card_fill(id: &str, selected: bool) -> Color32 {
    if selected {
        return Color32::from_rgb(62, 54, 38);
    }
    match id {
        "granary" => Color32::from_rgb(44, 39, 32),
        "market" => Color32::from_rgb(42, 36, 44),
        "well" => Color32::from_rgb(30, 42, 48),
        "hut" => Color32::from_rgb(45, 36, 33),
        "shrine" => Color32::from_rgb(38, 35, 48),
        "woods" => Color32::from_rgb(29, 41, 34),
        "field" => Color32::from_rgb(41, 42, 29),
        _ => Color32::from_rgb(38, 42, 48),
    }
}

fn draw_weather_overlay(painter: &egui::Painter, rect: egui::Rect, weather_kind: &str, time: f64) {
    let wk = weather_kind.to_lowercase();
    // Bound the clock before conversion so long sessions retain subframe precision.
    let phase = (time % 3600.0) as f32;
    if wk.contains("rain") || wk.contains("storm") {
        for i in 0..18 {
            let fx = (phase.mul_add(19.0, i as f32 * 53.0) % rect.width()).max(8.0);
            let fy = (phase.mul_add(23.0, i as f32 * 37.0) % (rect.height() - 24.0)).max(8.0);
            let p1 = egui::pos2(rect.left() + fx, rect.top() + fy);
            let p2 = p1 + egui::vec2(-4.0, 12.0);
            painter.line_segment(
                [p1, p2],
                egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(130, 175, 230, 55)),
            );
        }
    } else if wk.contains("snow") || wk.contains("frost") {
        for i in 0..16 {
            let fx = (phase.mul_add(13.0, i as f32 * 61.0) % rect.width()).max(8.0);
            let fy = (phase.mul_add(17.0, i as f32 * 41.0) % (rect.height() - 16.0)).max(8.0);
            painter.circle_filled(
                egui::pos2(rect.left() + fx, rect.top() + fy),
                2.0,
                Color32::from_rgba_unmultiplied(230, 240, 255, 65),
            );
        }
    }
}

const fn memory_kind(kind: society_sim::MemoryKind) -> &'static str {
    use society_sim::MemoryKind::{Milestone, Own, Reflection, Scar, Tradition, Witnessed};
    match kind {
        Own => "Own",
        Witnessed => "Witnessed",
        Reflection => "Reflection",
        Scar => "Scar",
        Tradition => "Tradition",
        Milestone => "Milestone",
    }
}

const fn event_style(kind: EventKind) -> (&'static str, Color32) {
    use EventKind::{
        Accusation, Betrayal, Birth, Bond, Confusion, Construction, Craft, Death, Divine, Harvest,
        Heal, Move, Prayer, Promise, Repair, Rest, Speech, System, Trade, Transfer,
    };
    let label = match kind {
        Speech => "Speech",
        Move => "Movement",
        Transfer => "Supplies",
        Harvest => "Harvest",
        Rest => "Rest",
        Betrayal => "Betrayal",
        Accusation => "Accusation",
        Promise => "Promise",
        Death => "Death",
        Birth => "Birth",
        Divine => "Divine",
        Craft => "Crafting",
        Construction => "Construction",
        Heal => "Healing",
        Prayer => "Prayer",
        Repair => "Repair",
        Trade => "Trade",
        Bond => "Bond",
        Confusion => "Rejected",
        System => "Village",
    };
    let color = match kind {
        Death | Betrayal | Accusation | Confusion => Color32::from_rgb(230, 140, 120),
        Birth | Heal | Bond => Color32::from_rgb(150, 205, 165),
        Harvest | Transfer | Construction | Craft | Repair | Trade => {
            Color32::from_rgb(215, 190, 130)
        },
        Divine | Prayer => Color32::from_rgb(190, 165, 230),
        _ => Color32::from_gray(200),
    };
    (label, color)
}

#[cfg(test)]
mod tests {
    use super::*;
    use society_server::TurnRecord;

    fn observer(world: World, rt: &tokio::runtime::Runtime) -> App {
        let save_path =
            std::env::temp_dir().join(format!("society-ui-observer-{}.json", std::process::id()));
        App::new(
            rt.handle().clone(),
            AppState {
                observer_revision: Arc::new(std::sync::atomic::AtomicU64::new(0)),
                world: Arc::new(tokio::sync::Mutex::new(world)),
                run: Arc::new(tokio::sync::Mutex::new(TurnLog::new())),
                telemetry: Arc::new(society_server::telemetry::Telemetry::open(&save_path, true)),
                save_path,
                save_writer: Arc::default(),
                save_error: Arc::new(tokio::sync::Mutex::new(None)),
            },
            Launch {
                port: 8100,
                view: "world",
                select: Some("Ada"),
                expand_factors: false,
                select_none: false,
                size: None,
                autostart: false,
                speed: 1,
                focus: false,
            },
        )
    }

    fn render(app: &mut App, tab: Tab, size: [f32; 2]) -> String {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size.into())),
                ..Default::default()
            },
            |root| {
                egui::CentralPanel::default().show(root, |ui| match tab {
                    Tab::World => app.draw_map(ui),
                    Tab::Council => app.draw_council(ui),
                    Tab::Feed => app.draw_feed(ui),
                    Tab::Inspector => app.draw_inspector(ui),
                });
            },
        );
        #[allow(
            clippy::items_after_statements,
            reason = "helper sits next to its single use"
        )]
        fn texts(shape: &egui::epaint::Shape, out: &mut String) {
            match shape {
                egui::epaint::Shape::Text(t) => {
                    out.push_str(&t.galley.job.text);
                    out.push('\n');
                },
                egui::epaint::Shape::Vec(shapes) => {
                    for s in shapes {
                        texts(s, out);
                    }
                },
                _ => {},
            }
        }
        let mut text = String::new();
        output.textures_delta.clear(); // Headless renderer does not upload textures.
        for clipped in output.shapes {
            texts(&clipped.shape, &mut text);
        }
        text
    }

    #[test]
    fn world_and_economy_feed_show_villager_construction() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut world = World::founding(7);
        while world.turn < 100 && world.completed_buildings() == 0 {
            society_sim::step(&mut world).unwrap();
        }
        assert!(world.completed_buildings() > 0);
        let completed = format!("Buildings · {} completed", world.completed_buildings());
        let event = world
            .events
            .iter()
            .find(|e| e.action == "construction_complete")
            .unwrap();
        let narration = event.text.clone();
        assert!(matches_feed_filter(event.kind, FeedFilter::Economy));
        let mut app = observer(world, &rt);
        app.poll();
        for width in [760.0, 1440.0] {
            let map = render(&mut app, Tab::World, [width, 1050.0]);
            assert!(map.contains(&completed), "{map}");
        }
        app.feed_filter = FeedFilter::Economy;
        app.feed_search = "construction_complete".into();
        let feed = render(&mut app, Tab::Feed, [1440.0, 1050.0]);
        assert!(feed.contains(narration.as_str()), "{feed}");
    }

    #[test]
    fn cached_feed_preserves_scroll_height_and_invalidates_filters() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut app = observer(World::founding(7), &rt);
        app.turns = (1..=240)
            .map(|turn| {
                Arc::new(TurnRecord {
                    turn,
                    day: 0,
                    agents: vec![silent_turn(Some("A remembered quiet turn"))],
                    births: Vec::new(),
                    summary: society_sim::turn::TurnSummary::default(),
                })
            })
            .collect();
        let initial = render(&mut app, Tab::Feed, [1120.0, 760.0]);
        assert_eq!(app.feed_heights.len(), 241);
        let height: f32 = app.feed_heights.values().map(|(height, _)| height).sum();
        let cached = render(&mut app, Tab::Feed, [1120.0, 760.0]);
        let cached_height: f32 = app.feed_heights.values().map(|(height, _)| height).sum();
        assert!((height - cached_height).abs() < 1.0);
        assert!(
            cached.len() < initial.len(),
            "offscreen rows must skip widgets"
        );
        assert!(!cached.contains("No events match"));
        app.feed_search = "unfindable text".into();
        let filtered = render(&mut app, Tab::Feed, [1120.0, 760.0]);
        assert!(filtered.contains("No events match"));
        assert!(app.feed_heights.values().all(|(_, count)| *count == 0));
        app.feed_search.clear();
        render(&mut app, Tab::Feed, [900.0, 600.0]);
        assert!(app.feed_heights.values().any(|(_, count)| *count > 0));
    }

    #[test]
    fn frame_pacing_counts_frames_once_and_discards_idle_time() {
        let mut pacing = FramePacing::default();
        for frame in 0..240 {
            let now = f64::from(frame) / 120.0;
            pacing.sample(now);
            pacing.sample(now); // Multiple egui passes are not extra frames.
        }
        assert!((pacing.fps().unwrap() - 120.0).abs() < 0.01);
        assert_eq!(pacing.intervals.len(), 120);
        pacing.sample(10.0);
        assert!(pacing.fps().is_none());
    }

    #[test]
    fn movement_is_continuous_when_retargeted_and_independent_of_frame_rate() {
        let origin = egui::Pos2::ZERO;
        for fps in [30, 60, 120, 240] {
            let mut motion = Motion::new(origin, 0.0);
            motion.retarget(egui::pos2(100.0, 0.0), 10.0);
            motion.advance(10.0, 0.1);
            assert_eq!(
                motion.position, origin,
                "idle time must not teleport a new target"
            );
            for frame in 1..=fps {
                motion.advance(10.0 + f64::from(frame) / f64::from(fps), 0.1);
            }
            assert!(motion.position.distance(motion.target) < 0.1);
            let before = motion.position;
            motion.retarget(egui::pos2(0.0, 100.0), 11.0);
            motion.advance(11.0, 0.1);
            assert_eq!(motion.position, before, "a new turn cannot jump the marker");
            motion.advance(11.05, 0.1);
            assert!(motion.position.x < before.x && motion.position.x > 0.0);
            assert!(motion.position.y > 0.0 && motion.position.y < 100.0);
        }
    }

    #[test]
    fn unchanged_frames_reuse_snapshots_and_same_turn_changes_invalidate_them() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut app = observer(World::founding(7), &rt);
        let agents = app.snapshot.as_ref().unwrap().agents.as_ptr();
        for _ in 0..120 {
            app.poll();
            assert_eq!(app.snapshot.as_ref().unwrap().agents.as_ptr(), agents);
        }
        {
            let mut world = app.state.world.blocking_lock();
            world.agent_mut("Ada").unwrap().water = 19;
            drop(world);
            app.state
                .observer_revision
                .fetch_add(1, std::sync::atomic::Ordering::Release);
        }
        app.poll();
        assert_eq!(
            app.snapshot
                .as_ref()
                .unwrap()
                .agents
                .iter()
                .find(|a| a.name == "Ada")
                .unwrap()
                .water,
            19
        );
        assert_eq!(app.snapshot.as_ref().unwrap().turn, 0);
        // The revision is essential: a reset can reuse both the seed and turn.
        {
            *app.state.world.blocking_lock() = World::founding(7);
            app.state
                .observer_revision
                .fetch_add(1, std::sync::atomic::Ordering::Release);
        }
        app.poll();
        assert_ne!(
            app.snapshot
                .as_ref()
                .unwrap()
                .agents
                .iter()
                .find(|a| a.name == "Ada")
                .unwrap()
                .water,
            19
        );
    }

    /// CPU frame work including tessellation. Native vsync/GPU timing must be
    /// measured separately on a 120Hz display. Run explicitly in release mode.
    #[test]
    #[ignore = "release performance probe; run with --release --ignored --nocapture"]
    fn observer_frame_budget_through_100x() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut app = observer(World::founding(7), &rt);
        let ctx = egui::Context::default();
        // A full retained log is more representative than an empty fresh UI.
        let mut world = World::founding(7);
        let mut records = Vec::new();
        for _ in 0..society_server::TURN_LOG_CAP {
            match society_sim::turn::step(&mut world) {
                Ok(record) => records.push(record),
                Err(_) => break,
            }
        }
        let records_for_events = world;
        let last = records.last().unwrap().clone();
        records.resize(society_server::TURN_LOG_CAP, last);
        *app.state.run.blocking_lock() = records.into_iter().map(Arc::new).collect();
        {
            let mut world = app.state.world.blocking_lock();
            world.events = records_for_events
                .events
                .iter()
                .map(Event::into_owned)
                .cycle()
                .take(100_000)
                .collect();
        }
        // Exercise the population bound and a full log, not only nine founders.
        {
            let mut world = app.state.world.blocking_lock();
            while world.agents.len() < society_sim::POPULATION_CAP {
                let mut villager = world.agents[0].clone();
                villager.name = format!("Villager {}", world.agents.len());
                world.agents.push(villager);
            }
            drop(world);
        }
        let mut time = 0.0;
        for speed in [1, 10, 25, 50, 75, 100] {
            app.speed = speed as f32;
            for tab in [Tab::World, Tab::Council, Tab::Feed, Tab::Inspector] {
                app.tab = tab;
                let mut samples = Vec::new();
                for frame in 0..240 {
                    time += 1.0 / 120.0;
                    // Exercise changed snapshots and layout at the requested rate.
                    if frame * speed / 120 != (frame + 1) * speed / 120 {
                        let mut world = app.state.world.blocking_lock();
                        world.turn += 1;
                        let place = world.places[world.turn as usize % world.places.len()].0;
                        world.agent_mut("Ada").unwrap().place = place;
                        drop(world);
                        app.state
                            .observer_revision
                            .fetch_add(1, std::sync::atomic::Ordering::Release);
                    }
                    let started = Instant::now();
                    let output = ctx.run_ui(
                        egui::RawInput {
                            time: Some(time),
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(1440.0, 900.0),
                            )),
                            ..Default::default()
                        },
                        |root| app.draw_ui(root),
                    );
                    let _primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
                    if frame >= 10 {
                        samples.push(started.elapsed());
                    }
                }
                samples.sort_unstable();
                let p95 = samples[samples.len() * 95 / 100];
                let p99 = samples[samples.len() * 99 / 100];
                println!(
                    "{speed}x tab {}: p95={:.3}ms p99={:.3}ms max={:.3}ms",
                    tab as u8,
                    p95.as_secs_f64() * 1000.0,
                    p99.as_secs_f64() * 1000.0,
                    samples.last().unwrap().as_secs_f64() * 1000.0
                );
                assert!(
                    p99 < FRAME_INTERVAL,
                    "{speed}x tab {} exceeded 120fps CPU budget: {p99:?}",
                    tab as u8
                );
            }
        }
    }

    #[test]
    fn playback_preserves_rate_across_frame_cadences_and_bounds_stalls() {
        let start = Instant::now();
        for multiplier in 1..=100 {
            let speed = multiplier as f32;
            let mut last = start;
            let mut turns = 0;
            for frame in 1..=600 {
                turns += playback_due(&mut last, start + Duration::from_millis(frame * 16), speed);
            }
            let expected = (9.6 * speed) as usize;
            assert!(
                turns.abs_diff(expected) <= 1,
                "speed {speed}: {turns} vs {expected}"
            );
        }
        let mut last = start;
        assert_eq!(
            playback_due(&mut last, start + Duration::from_millis(999), 1.0),
            0
        );
        assert_eq!(
            playback_due(&mut last, start + Duration::from_secs(1), 1.0),
            1
        );
        assert_eq!(
            playback_due(&mut last, start + Duration::from_secs(60), 100.0),
            4
        );
        assert_eq!(
            playback_due(&mut last, start + Duration::from_secs(60), 100.0),
            0
        );
    }

    #[test]
    fn paused_busy_and_failed_playback_do_not_schedule_more_turns() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut app = observer(World::founding(7), &rt);
        app.last_turn = Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
        app.advance_playback(Instant::now());
        assert!(!app.busy);
        app.auto = true;
        app.busy = true;
        app.advance_playback(Instant::now());
        assert!(app.pending.is_none());
        let (tx, rx) = std::sync::mpsc::channel();
        app.pending = Some((rx, Instant::now()));
        tx.send((0, Some("save failed".into()))).unwrap();
        app.drain_pending();
        assert!(!app.auto && !app.busy);
        assert!(app.status.contains("save failed"));
        let (tx, rx) = std::sync::mpsc::channel();
        app.pending = Some((rx, Instant::now()));
        app.auto = true;
        app.busy = true;
        drop(tx);
        app.drain_pending();
        assert!(!app.auto && !app.busy);
    }

    #[test]
    fn home_ring_fits_supported_widths_without_horizontal_scroll() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut app = observer(World::founding(7), &rt);
        for width in [800.0, 870.0, 1100.0] {
            let ctx = egui::Context::default();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 760.0),
                    )),
                    ..Default::default()
                },
                |root| {
                    egui::CentralPanel::default().show(root, |ui| {
                        let available = ui.available_width();
                        app.draw_ring(ui, 340.0);
                        assert!(ui.min_rect().width() <= available + 1.0);
                    });
                },
            );
            output.textures_delta.clear();
            let text_shapes: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t),
                    _ => None,
                })
                .collect();
            for name in [
                "Ada", "Bo", "Cor", "Mira", "Tam", "Nell", "Odo", "Sable", "Wren",
            ] {
                assert!(
                    text_shapes.iter().any(|t| t.galley.job.text == name),
                    "missing {name} at {width}"
                );
            }
        }
    }

    #[test]
    fn complete_home_renders_controls_and_ring_at_supported_sizes() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut app = observer(World::founding(7), &rt);
        for size in [[900.0, 600.0], [1120.0, 760.0]] {
            let ctx = egui::Context::default();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size.into())),
                    ..Default::default()
                },
                |root| app.draw_ui(root),
            );
            output.textures_delta.clear();
            let text: String = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.job.text.as_str()),
                    _ => None,
                })
                .collect();
            for label in ["Simulate", "Speed", "Granary", "Woods", "Shrine", "Ada"] {
                assert!(text.contains(label), "missing {label}: {text}");
            }
            for clipped in &output.shapes {
                if let egui::Shape::Text(t) = &clipped.shape {
                    if [
                        "Granary", "Woods", "Shrine", "Hut", "Well", "Field", "Market",
                    ]
                    .iter()
                    .any(|p| t.galley.job.text.starts_with(p))
                    {
                        let bounds = t.galley.rect.translate(t.pos.to_vec2());
                        assert!(
                            clipped.clip_rect.contains_rect(bounds),
                            "place clipped: {} {bounds:?}",
                            t.galley.job.text
                        );
                    }
                }
            }
            let simulate = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == "Simulate" => {
                        Some(t.pos + t.galley.size() * 0.5)
                    },
                    _ => None,
                })
                .unwrap();
            for pressed in [true, false] {
                let mut click = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size.into())),
                        events: vec![
                            egui::Event::PointerMoved(simulate),
                            egui::Event::PointerButton {
                                pos: simulate,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                        ..Default::default()
                    },
                    |root| app.draw_ui(root),
                );
                click.textures_delta.clear();
            }
            assert!(app.auto, "Simulate did not start playback");
            // Keep a worker marked in flight while clicking Pause: it must remain usable.
            app.busy = true;
            for pressed in [true, false] {
                let mut click = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size.into())),
                        events: vec![
                            egui::Event::PointerMoved(simulate),
                            egui::Event::PointerButton {
                                pos: simulate,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                        ..Default::default()
                    },
                    |root| app.draw_ui(root),
                );
                click.textures_delta.clear();
            }
            assert!(!app.auto, "Pause did not stop playback");
            app.busy = false;
            if size[0] > 1100.0 {
                let edge = output
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.job.text.starts_with("Villagers ") => {
                            Some(t.pos.x - 8.0)
                        },
                        _ => None,
                    })
                    .unwrap();
                for (x, pressed) in [(edge, true), (400.0, true), (400.0, false)] {
                    let pos = egui::pos2(x, 400.0);
                    let mut drag = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                size.into(),
                            )),
                            events: vec![
                                egui::Event::PointerMoved(pos),
                                egui::Event::PointerButton {
                                    pos,
                                    button: egui::PointerButton::Primary,
                                    pressed,
                                    modifiers: egui::Modifiers::NONE,
                                },
                            ],
                            ..Default::default()
                        },
                        |root| app.draw_ui(root),
                    );
                    drag.textures_delta.clear();
                    let ring_width = drag
                        .shapes
                        .iter()
                        .find_map(|s| match &s.shape {
                            egui::Shape::Rect(r)
                                if r.rect.height() > 300.0 && r.corner_radius.nw == 10 =>
                            {
                                Some(r.rect.width())
                            },
                            _ => None,
                        })
                        .unwrap();
                    assert!(ring_width >= 800.0, "roster squeezed ring to {ring_width}");
                }
            }
        }
    }

    #[test]
    fn playback_completion_preserves_history_and_failed_save_outcomes() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        for (requested, fail_save) in [(0, false), (1, false), (3, false), (3, true)] {
            let dir = std::env::temp_dir().join(format!(
                "society-completion-{}-{requested}-{fail_save}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let save = dir.join("village.json");
            let state = society_server::boot(7, &save, true).unwrap();
            let mut expected = state.world.blocking_lock().clone();
            if fail_save {
                std::fs::remove_file(&save).unwrap();
                std::fs::create_dir(&save).unwrap();
            }
            let mut app = observer(World::founding(7), &rt);
            app.state = state;
            app.refresh();
            app.auto = true;
            app.request_turn(requested);
            let deadline = Instant::now() + Duration::from_secs(10);
            while app.busy && Instant::now() < deadline {
                app.drain_pending();
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(!app.busy, "worker did not finish");
            let completed = if fail_save { 1 } else { requested };
            let mut expected_records = Vec::new();
            for _ in 0..completed {
                expected_records.push(society_sim::turn::step(&mut expected).unwrap());
                apply_village_systems(&mut expected);
            }
            app.poll();
            assert_eq!(
                serde_json::to_value(app.turns.iter().map(Arc::as_ref).collect::<Vec<_>>())
                    .unwrap(),
                serde_json::to_value(&expected_records).unwrap()
            );
            assert_eq!(
                serde_json::to_value(&*app.state.world.blocking_lock()).unwrap(),
                serde_json::to_value(&expected).unwrap()
            );
            let journal = society_server::diagnostics::scan_journal(&save, 0, 10);
            for (entry, record) in journal.entries.iter().zip(&expected_records) {
                assert_eq!(
                    serde_json::to_value(&entry.record).unwrap(),
                    serde_json::to_value(record).unwrap()
                );
            }
            assert_eq!(journal.entries.len(), completed);
            let audit = society_server::diagnostics::scan_audit(&save, 100);
            let outcome = audit.entries.iter().find(|e| e.action == "turns").unwrap();
            assert_eq!(outcome.detail["committed"], completed);
            assert_eq!(outcome.detail["failed"], fail_save);
            if fail_save {
                assert!(!app.auto);
                assert!(app
                    .status
                    .starts_with("Playback paused: turn 0 committed but not saved:"));
                assert!(app.state.save_error.blocking_lock().is_some());
            } else {
                assert!(app.auto);
                let noun = if completed == 1 { "turn" } else { "turns" };
                assert!(app.status.starts_with(&format!("{completed} {noun} · ")));
                assert_eq!(
                    serde_json::to_value(
                        society_server::persistence::load(&save).unwrap().unwrap()
                    )
                    .unwrap(),
                    serde_json::to_value(&expected).unwrap()
                );
            }
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn playback_worker_commits_fast_forward_and_pause_with_real_saves() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("society-playback-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let save = dir.join("village.json");
        let state = society_server::boot(7, &save, true).unwrap();
        let mut app = observer(World::founding(7), &rt);
        app.state = state;
        app.refresh();
        app.auto = true;
        app.speed = 100.0;
        let ctx = egui::Context::default();
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(2) {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1120.0, 760.0),
                    )),
                    ..Default::default()
                },
                |root| app.draw_ui(root),
            );
            output.textures_delta.clear();
            std::thread::sleep(Duration::from_millis(16));
        }
        app.auto = false;
        let paused_at = app.state.world.blocking_lock().turn;
        while app.busy && started.elapsed() < Duration::from_secs(5) {
            app.drain_pending();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!app.busy, "worker did not finish");
        let committed = app.state.world.blocking_lock().turn;
        println!(
            "100x playback: {committed} turns in {:.2}s including per-turn saves",
            started.elapsed().as_secs_f64()
        );
        // The floor only has to separate catch-up from the 1x rate (about two
        // turns in this window); a turn costs an fsync'd save, journal and
        // audits, so the exact count measures the disk, not the code.
        assert!(
            committed >= 12,
            "playback did not fast-forward: {committed} turns"
        );
        assert!(committed <= paused_at + 4);
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&save).unwrap()).unwrap();
        assert!(saved.to_string().contains(&format!("\"turn\":{committed}")));
        app.advance_playback(Instant::now() + Duration::from_secs(1));
        assert!(!app.busy);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn crowded_ring_keeps_complete_villager_targets_clear_of_places() {
        let bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        for crowded_place in [
            "granary", "market", "well", "hut", "shrine", "woods", "field",
        ] {
            let to_screen = |id: &str| {
                let p = fixed_place_pos(id);
                egui::pos2(
                    (p.x / MAP_W).mul_add(660.0, 70.0),
                    (p.y / MAP_H).mul_add(370.0, 65.0),
                )
            };
            let mut occupied: Vec<_> = [
                "granary", "market", "well", "hut", "shrine", "woods", "field",
            ]
            .iter()
            .map(|id| egui::Rect::from_center_size(to_screen(id), egui::vec2(158.0, 70.0)))
            .collect();
            for i in 0..society_sim::POPULATION_CAP {
                let slot = villager_slot(
                    bounds.shrink(29.0),
                    to_screen(crowded_place),
                    egui::vec2(((i % 3) as f32).mul_add(12.0, 100.0), 30.0),
                    &occupied,
                )
                .expect("invariant: all villagers fit");
                assert!(bounds.contains_rect(slot));
                assert!(occupied.iter().all(|r| !r.intersects(slot)));
                occupied.push(slot.expand(4.0));
            }
        }
    }

    #[test]
    fn busy_world_reports_skipped_observer_actions() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut app = observer(World::founding(7), &rt);
        let state = app.state.clone();
        let _guard = state.world.try_lock().unwrap();

        app.trigger_intervention(VillageIntervention::RingBell);
        assert!(app.status.contains("busy"));
        assert!(app.status.contains("try"));

        app.custom_event_text = "A visitor arrived".into();
        app.inject_custom_chronicle();
        assert!(app.status.contains("busy"));
        assert!(app.status.contains("try"));
        assert_eq!(app.custom_event_text, "A visitor arrived");
    }

    #[test]
    fn world_and_inspector_render_extended_simulation_state() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut w = World::founding(7);
        let ada = w.agent_mut("Ada").unwrap();
        ada.water = 7;
        ada.ailment = Some(society_sim::Ailment::Fever);
        ada.current_goal = "Find medicinal herbs".into();
        let mut app = observer(w, &rt);
        for size in [[900.0, 600.0], [1120.0, 760.0]] {
            let world = render(&mut app, Tab::World, size);
            assert!(
                world.contains("Granary") && world.contains("Well"),
                "{world}"
            );
        }
        let world = render(&mut app, Tab::World, [900.0, 2400.0]);
        assert!(
            world.contains("Water") && world.contains("Herbs"),
            "{world}"
        );
        let inspector = render(&mut app, Tab::Inspector, [900.0, 2400.0]);
        for expected in [
            "Steward",
            "Fever",
            "Find medicinal herbs",
            "Water: 7",
            "Health",
            "Thirst",
            "Skills",
            "Relationships & trust",
            "Available actions",
            "Memories",
        ] {
            assert!(
                inspector.contains(expected),
                "missing {expected} in {inspector}"
            );
        }
    }

    #[test]
    fn saved_events_render_without_session_turn_records() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut w = World::founding(7);
        for (kind, action) in [
            (EventKind::Craft, "craft"),
            (EventKind::Heal, "heal"),
            (EventKind::Trade, "trade"),
            (EventKind::Prayer, "pray"),
            (EventKind::Repair, "repair"),
            (EventKind::Bond, "console"),
        ] {
            w.push_event(Event {
                turn: 0,
                actor: "Ada".into(),
                place: Place::Market,
                kind,
                action: action.into(),
                text: format!("saved {action}").into(),
                spoken: false,
                social: None,
                intensity: None,
                grounded: None,
                divine: false,
            });
        }
        let mut app = observer(w, &rt);
        assert!(app.turns.is_empty());
        let feed = render(&mut app, Tab::Feed, [1120.0, 1800.0]);
        for expected in [
            "saved craft",
            "saved heal",
            "saved trade",
            "saved pray",
            "saved repair",
            "saved console",
        ] {
            assert!(feed.contains(expected), "missing {expected} in {feed}");
        }
    }

    #[test]
    fn council_and_village_systems_enrich_living_parish() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut w = World::founding(7);
        w.turn = 12;
        if let Some(ada) = w.agent_mut("Ada") {
            ada.hunger = 2;
            ada.food = 0;
        }
        let emitted = apply_village_systems(&mut w);
        assert!(emitted >= 1, "expected festival or parish relief event");
        let mut app = observer(w, &rt);
        let council = render(&mut app, Tab::Council, [1120.0, 1800.0]);
        for expected in [
            "Parish Council & Economy",
            "Civic Leadership & Decrees",
            "Market Exchange & Scarcity Index",
            "Households & Hearths",
            "Village Factions & Feuds",
        ] {
            assert!(
                council.contains(expected),
                "missing {expected} in {council}"
            );
        }
    }

    #[test]
    fn feed_filters_hide_unmatched_eventless_turns() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut app = observer(World::founding(7), &rt);
        app.turns.push_back(Arc::new(TurnRecord {
            turn: 999,
            day: 1,
            agents: vec![silent_turn(Some("Unique rejection reason"))],
            births: Vec::new(),
            summary: society_sim::turn::TurnSummary::default(),
        }));
        app.feed_search = "no such villager".into();
        let text = render(&mut app, Tab::Feed, [900.0, 600.0]);
        assert!(text.contains("No events match these filters."));
        assert!(!text.contains("Unique rejection reason"));
        assert!(!text.contains("turn 999"));
        app.feed_search = "unique rejection".into();
        let text = render(&mut app, Tab::Feed, [900.0, 600.0]);
        assert!(text.contains("Unique rejection reason"));
        app.feed_search.clear();
        app.feed_filter = FeedFilter::Economy;
        let text = render(&mut app, Tab::Feed, [900.0, 600.0]);
        assert!(!text.contains("Unique rejection reason"));
        assert!(!text.contains("turn 999"));
    }

    /// A committed turn with no matching event, so the feed takes the
    /// eventless row path: the one that prints the villager's words.
    fn feed_with_turn(say: &str, note: Option<&str>) -> String {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let w = World::founding(7);
        let mut app = observer(w, &rt);
        app.turns.push_back(Arc::new(TurnRecord {
            turn: 3,
            day: 1,
            agents: vec![AgentTurn {
                name: "Ada".into(),
                decision_id: Some("7:3:Ada".into()),
                action: "speak".into(),
                accepted: true,
                note: note.map(str::to_owned),
                say: say.into(),
                why: "hunger".into(),
                social: "speak".into(),
                addressee: Some("Bo".into()),
                register: Some("wary and guarded".into()),
                dilemma: None,
                intensity: Some(1.5),
                grounded: Some(0.7),
                confidence: Some(0.9),
                factors: Vec::new(),
                rejected: Vec::new(),
                event_range: None,
                job: None,
                lie: false,
            }],
            births: Vec::new(),
            summary: society_sim::turn::TurnSummary::default(),
        }));
        render(&mut app, Tab::Feed, [1120.0, 1200.0])
    }

    /// A turn with the two fields the observer could not see before, and no
    /// words: the state the engine commits when the villager stays silent.
    fn silent_turn(note: Option<&str>) -> AgentTurn {
        AgentTurn {
            name: "Ada".into(),
            decision_id: None,
            action: "speak".into(),
            accepted: true,
            note: note.map(str::to_owned),
            say: String::new(),
            why: "hunger".into(),
            social: "speak".into(),
            addressee: Some("Bo".into()),
            register: Some("wary and guarded".into()),
            dilemma: None,
            intensity: Some(1.5),
            grounded: Some(0.7),
            confidence: Some(0.9),
            factors: Vec::new(),
            rejected: Vec::new(),
            event_range: None,
            job: None,
            lie: false,
        }
    }

    #[test]
    fn silent_turn_renders_its_note_instead_of_an_empty_line() {
        let note = "dropped a line copied verbatim from the card";
        let feed = feed_with_turn("", Some(note));
        // The note takes the missing line's place, printed once and not twice.
        assert_eq!(feed.matches(note).count(), 1, "{feed}");
        // The words drawn for that turn are the note: the last thing the row
        // shows is the note, where the line would have been. (The flat text
        // dump also contains blank lines between sections, so the property
        // under test is the row's own text, not the absence of blanks.)
        let header = feed
            .lines()
            .position(|l| l.contains("Ada · Speak · Accepted"))
            .expect("the villager's row");
        let row: Vec<&str> = feed
            .lines()
            .skip(header)
            .take_while(|l| !l.trim().is_empty())
            .collect();
        assert_eq!(row.last().copied(), Some(note), "{feed}");
        let turn = silent_turn(Some(note));
        assert_eq!(turn_words(&turn), TurnWords::Silent { note });
        // The turn's labels are visible on the row.
        assert!(feed.contains("Motive: hunger"), "{feed}");
        assert!(feed.contains("Register: wary and guarded"), "{feed}");
        assert!(feed.contains("To: Bo"), "{feed}");
    }

    #[test]
    fn spoken_turn_renders_its_line() {
        let say = "the granary is short again";
        let note = "accepted after the gate";
        let feed = feed_with_turn(say, Some(note));
        assert!(feed.contains(say), "{feed}");
        assert!(feed.contains(note), "{feed}");
        let mut turn = silent_turn(Some(note));
        turn.say = say.into();
        assert_eq!(
            turn_words(&turn),
            TurnWords::Spoken {
                say,
                note: Some(note)
            }
        );
    }

    #[test]
    fn inspector_shows_the_recorded_decision_factors() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let w = World::founding(7);
        let mut app = observer(w, &rt);
        app.expand_factors = true;
        app.poll();
        let insp = render(&mut app, Tab::Inspector, [1120.0, 1200.0]);
        assert!(insp.contains("Decision factors"), "{insp}");
        assert!(insp.contains("no decision recorded this session"), "{insp}");

        let recorded = Arc::new(TurnRecord {
            turn: 1,
            day: 0,
            agents: vec![{
                let mut at = silent_turn(None);
                at.name = "Ada".into();
                at.factors = vec![("profession_ready".into(), 3.0), ("mood_pull".into(), 1.0)];
                at
            }],
            births: Vec::new(),
            summary: society_sim::turn::TurnSummary::default(),
        });
        app.state
            .run
            .blocking_lock()
            .push_back(Arc::clone(&recorded));
        app.state
            .observer_revision
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        app.poll();
        assert!(Arc::ptr_eq(app.turns.back().unwrap(), &recorded));
        let insp = render(&mut app, Tab::Inspector, [1120.0, 1200.0]);
        assert!(insp.contains("profession_ready: 3.00"), "{insp}");
        assert!(insp.contains("mood_pull: 1.00"), "{insp}");
    }

    #[test]
    fn turn_metadata_prints_labels_and_omits_absent_ones() {
        let turn = silent_turn(Some("silent"));
        assert_eq!(
            turn_meta(&turn),
            "Accepted · social Speak · grounded 0.70 · intensity 1.50 \
             · Motive: hunger · Register: wary and guarded · To: Bo"
        );
        let mut bare = turn;
        bare.why = String::new();
        bare.register = None;
        bare.addressee = None;
        assert_eq!(
            turn_meta(&bare),
            "Accepted · social Speak · grounded 0.70 · intensity 1.50"
        );
    }
}
