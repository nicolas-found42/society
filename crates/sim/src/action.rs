use serde::{Deserialize, Serialize};

use crate::check;
use crate::memory::{Memory, MemoryKind};
use crate::world::{Agent, Event, EventKind, Place, Promise, Season, World, NEUTRAL_TRUST};

/// How much of a line's trust weight survives when the listener believes
/// none of the speaker's word. At [`crate::world::NEUTRAL_CREDIBILITY`] the
/// weight is exactly 1.0, so an untested speaker moves trust by the act's own
/// delta; a villager caught lying is heard at half strength afterwards.
const CREDIBILITY_WEIGHT_FLOOR: f32 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verb {
    Speak,
    Rest,
    Take,
    Give,
    Forage,
    Help,
    Steal,
    Accuse,
    Promise,
    Move,
    DrawWater,
    Chop,
    Build,
    GatherHerbs,
    Craft,
    Tend,
    Heal,
    Trade,
    Pray,
    Repair,
    Console,
}

impl Verb {
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Speak => "speak",
            Self::Rest => "rest",
            Self::Take => "take",
            Self::Give => "give",
            Self::Forage => "forage",
            Self::Help => "help",
            Self::Steal => "steal",
            Self::Accuse => "accuse",
            Self::Promise => "promise",
            Self::Move => "move",
            Self::DrawWater => "draw_water",
            Self::Chop => "chop",
            Self::Build => "build",
            Self::GatherHerbs => "gather_herbs",
            Self::Craft => "craft",
            Self::Tend => "tend",
            Self::Heal => "heal",
            Self::Trade => "trade",
            Self::Pray => "pray",
            Self::Repair => "repair",
            Self::Console => "console",
        }
    }
}

/// A fully resolved intent. `action` is the stable wire id the model chooses
/// from the enumerated affordances; nothing here is inferred later.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Intent {
    /// Stable id: `speak`, `rest`, `take`, `give`, `forage`, `help`, `steal`,
    /// `accuse`, `promise`, or `go:<place>`.
    pub action: String,
    pub verb: Verb,
    pub place: Option<Place>,
}

impl Intent {
    #[must_use]
    pub fn parse(action: &str, from: Place) -> Option<Self> {
        if let Some(rest) = action.strip_prefix("go:") {
            let dest = Place::from_id(rest)?;
            if !from.adjacent().contains(&dest) {
                return None;
            }
            return Some(Self {
                action: action.to_owned(),
                verb: Verb::Move,
                place: Some(dest),
            });
        }
        let verb = match action {
            "speak" => Verb::Speak,
            "rest" => Verb::Rest,
            "take" => Verb::Take,
            "give" => Verb::Give,
            "forage" => Verb::Forage,
            "help" => Verb::Help,
            "steal" => Verb::Steal,
            "accuse" => Verb::Accuse,
            "promise" => Verb::Promise,
            "draw_water" => Verb::DrawWater,
            "chop" => Verb::Chop,
            "build" => Verb::Build,
            "gather_herbs" => Verb::GatherHerbs,
            "craft" => Verb::Craft,
            "tend" => Verb::Tend,
            "heal" => Verb::Heal,
            "trade" => Verb::Trade,
            "pray" => Verb::Pray,
            "repair" => Verb::Repair,
            "console" => Verb::Console,
            _ => return None,
        };
        Some(Self {
            action: action.to_owned(),
            verb,
            place: None,
        })
    }
}

/// Prose rendering of a wire action id, for the lines and memories.
///
/// Lines and memories carry the phrase, never the id: a raw id like
/// `draw_water` in past speech would be read back as a word the villager
/// once said. A place id becomes a direction, so `go:market` reads "leave for
/// market". An unknown id falls back to its own spelling with underscores
/// turned into spaces.
#[must_use]
pub fn action_phrase(action: &str) -> String {
    if let Some(place) = action.strip_prefix("go:") {
        return format!("leave for {}", place.replace('_', " "));
    }
    let phrase = match action {
        "speak" => "speak aloud",
        "rest" => "rest",
        "take" => "take food from the store here",
        "give" => "give food to someone here",
        "forage" => "forage here for food",
        "help" => "help someone here",
        "steal" => "take what belongs to someone else",
        "accuse" => "accuse someone here",
        "promise" => "promise someone here",
        "draw_water" => "draw water from the well",
        "chop" => "chop wood",
        "build" => "work on a building",
        "gather_herbs" => "gather herbs",
        "craft" => "craft a tool",
        "tend" => "tend the field",
        "heal" => "heal the sick",
        "trade" => "trade at the market",
        "pray" => "pray at the shrine",
        "repair" => "repair what is broken",
        "console" => "console someone here",
        _ => return action.replace('_', " "),
    };
    phrase.to_owned()
}

/// Every action the simulator will accept for this agent right now, in the
/// exact spelling the model must choose from.
#[must_use]
pub fn affordances(w: &World, a: &Agent) -> Vec<String> {
    let here = w.place_state(a.place);
    let others = w.present(a.place, &a.name);
    // Urgency is code's business. A villager who is starving and empty-handed
    // is not offered conversation, rest, or generosity: the only actions that
    // can save them are eating here, working the ground here, or walking toward
    // food. Without this filter a small chooser reliably picks `speak` and the
    // settlement dies with a full granary.
    let desperate = a.hunger >= 2 && a.food == 0;

    let mut v = Vec::new();
    if here.food > 0 {
        v.push("take".to_owned());
        if here.owner.is_some() {
            v.push("steal".into());
        }
    }
    if a.place.can_harvest() {
        v.push("forage".into());
    }
    if desperate {
        // Only moves that lead somewhere with food, or that can be worked.
        let mut moves: Vec<String> = a
            .place
            .adjacent()
            .iter()
            .filter(|p| w.place_state(**p).food > 0 || p.can_harvest())
            .map(|p| format!("go:{}", p.id()))
            .collect();
        if moves.is_empty() {
            moves = a
                .place
                .adjacent()
                .iter()
                .map(|p| format!("go:{}", p.id()))
                .collect();
        }
        v.extend(moves);
        // Nothing edible anywhere in reach: they may still talk someone into
        // sharing, which is the only option left.
        if v.is_empty() {
            v.push("speak".into());
        }
        return v;
    }

    v.insert(0, "speak".to_owned());
    v.push("rest".into());
    if a.place.can_draw_water() && here.water > 0 {
        v.push("draw_water".into());
    }
    if a.place.can_chop() && here.wood > 0 {
        v.push("chop".into());
    }
    if crate::building::ready(w, a) {
        v.push("build".into());
    }
    if a.place.can_gather_herbs() && here.herbs > 0 {
        v.push("gather_herbs".into());
    }
    if a.place.can_craft() && (a.wood > 0 || here.wood > 0) {
        v.push("craft".into());
    }
    if a.place == Place::Field {
        v.push("tend".into());
    }
    if (a.herbs > 0 || here.herbs > 0)
        && (a.ailment.is_some()
            || a.health < 10
            || others.iter().any(|o| {
                w.agent(o)
                    .is_some_and(|oa| oa.ailment.is_some() || oa.health < 10)
            }))
    {
        v.push("heal".into());
    }
    if a.place == Place::Market && (a.wood > 0 || a.herbs > 0 || a.tools > 0 || a.coin > 0) {
        v.push("trade".into());
    }
    if a.place == Place::Shrine {
        v.push("pray".into());
    }
    if (a.wood > 0 || here.wood > 0)
        && (here.condition < 5 || (a.place == Place::Hut && !here.hearth_lit))
    {
        v.push("repair".into());
    }
    if a.food > 0 && !others.is_empty() {
        v.push("give".into());
        v.push("help".into());
    }
    if !others.is_empty() {
        v.push("console".into());
        v.push("accuse".into());
        v.push("promise".into());
    }
    for p in a.place.adjacent() {
        v.push(format!("go:{}", p.id()));
    }
    v
}

/// How many turns back the novelty term looks (spec constants: "Novelty
/// window 3 turns", the existing groove-breaker).
pub const NOVELTY_WINDOW: u64 = 3;

/// The kinds of act the shortlist covers. The category decides what the menu
/// represents, never how much a given action is worth. The mapping itself is
/// the action metadata table's; this alias keeps the shortlist's vocabulary.
type Category = crate::catalog::Category;

/// Every category, in the order the shortlist renders, so the criteria order
/// is stable for a given state.
const CATEGORIES: [Category; 5] = [
    Category::Need,
    Category::Social,
    Category::Work,
    Category::Rest,
    Category::Move,
];

/// The action ids `name` took in the last three turns and in the last two,
/// read out of the world's own event log: the world already records what
/// everyone did, so no new `Agent` field is needed.
///
/// The bounds are by turn distance, not by event count: an action at
/// `w.turn - 3` is in the three-turn set, and one at `w.turn - 2` or later is
/// in the two-turn set (the current turn has no action yet when the menu is
/// built).
pub(crate) fn recent_actions<'w>(w: &'w World, name: &str) -> (Vec<&'w str>, Vec<&'w str>) {
    let mut in_three = Vec::new();
    let mut in_two = Vec::new();
    let min_turn = w.turn.saturating_sub(3);
    for e in w.events.iter().rev() {
        if e.turn < min_turn {
            break;
        }
        if e.actor != name {
            continue;
        }
        let age = w.turn.saturating_sub(e.turn);
        in_three.push(e.action.as_str());
        if age <= 2 {
            in_two.push(e.action.as_str());
        }
    }
    (in_three, in_two)
}

/// The menu the policy chooses from: a handful of actions that cover
/// the kinds of act available, not every legal action.
///
/// Measured, 27 of 45 decisions (60 %) were communicative (`speak`, `help`,
/// `console`, `trade`) and scored on no hunger or thirst need, and four
/// villagers repeated one action for four turns running. A list of up to
/// eighteen legal actions is not a choice, and an unchanging list invites the
/// same answer twice.
///
/// The result is always a subset of [`affordances`] and never empty: when
/// every option is filtered out, the full legal list comes back. It reads `w`
/// and `a` only, with no RNG and no mutation, so the same state always returns
/// the same list: one representative per available category in the category
/// order, then at most one action the villager has NOT taken recently
/// (novelty), and never one they took in the last two turns.
#[must_use]
pub fn shortlist(w: &World, a: &Agent) -> Vec<String> {
    let (recent_three, recent_two) = recent_actions(w, &a.name);
    shortlist_with_history(w, a, &recent_three, &recent_two)
}

pub(crate) fn shortlist_with_history(
    w: &World,
    a: &Agent,
    recent_three: &[&str],
    recent_two: &[&str],
) -> Vec<String> {
    let legal = affordances(w, a);

    let mut chosen: Vec<String> = Vec::new();
    for category in CATEGORIES {
        if let Some(rep) = representative(w, &legal, category, a, recent_three) {
            chosen.push(rep);
        }
    }

    // The loop-breaker. The measured failure was four villagers repeating one
    // action for four turns running; an action taken in each of the last two
    // turns is a groove, not a decision. It runs before the fresh option so
    // that a category whose only representative was just dropped can be
    // restored by that option.
    chosen.retain(|c| !recent_two.contains(&c.as_str()));

    // One option the villager has not taken in the last three turns, so the
    // menu is not the same list twice, preferring a category the loop-breaker
    // left unrepresented. Deterministic: the first such action in the legal
    // list's order. A fresh action is never in the last two turns, so adding it
    // after the loop-breaker is the same as adding it before.
    let mut new_option: Option<String> = None;
    let mut first_fresh: Option<String> = None;
    for action in &legal {
        if chosen.contains(action) || recent_three.contains(&action.as_str()) {
            continue;
        }
        if first_fresh.is_none() {
            first_fresh = Some(action.clone());
        }
        if !chosen.iter().any(|c| {
            crate::catalog::meta_for(c).category == crate::catalog::meta_for(action).category
        }) {
            new_option = Some(action.clone());
            break;
        }
    }
    if new_option.is_none() {
        new_option = first_fresh;
    }
    if let Some(action) = new_option {
        chosen.push(action);
    }

    if chosen.is_empty() {
        return legal;
    }
    chosen
}

/// One legal action of `category`: the first one the villager has not taken in
/// the last three turns, else the first legal one.
fn representative(
    w: &World,
    legal: &[String],
    category: Category,
    a: &Agent,
    recent_three: &[&str],
) -> Option<String> {
    let options: Vec<&String> = legal
        .iter()
        .filter(|action| crate::catalog::meta_for(action).category == category)
        .collect();
    if options.is_empty() {
        return None;
    }

    // A work order waiting here is the work representative: the villager's
    // profession names what their hands are for, and the shortlist should
    // show that one rather than the first work verb in list order. Deep
    // lapse names prayer when no order waits (ticket #24): below 0.5
    // devotion `pray` joins the menu, so a full verb gets exercised without
    // displacing early-game labor. The turn-21 seed-99 prayer that tipped a
    // woods cascade came from a 1.0 threshold firing too early. Orders come
    // first so prayer fills idle time without displacing stocked work.
    if category == Category::Work {
        if let Some(build) = options.iter().find(|action| action.as_str() == "build") {
            return Some((*build).clone());
        }
        if let Some(order) = crate::profession::available_orders(w, a).iter().find(|o| {
            options
                .iter()
                .any(|action| Intent::parse(action, a.place).is_some_and(|i| i.verb == o.verb))
        }) {
            if let Some(action) = options
                .iter()
                .find(|action| Intent::parse(action, a.place).is_some_and(|i| i.verb == order.verb))
            {
                return Some((*action).clone());
            }
        }
        if a.devotion < 0.5 {
            if let Some(pray) = options.iter().find(|action| action.as_str() == "pray") {
                return Some((*pray).clone());
            }
        }
    }

    // Survival is code's business, so the need representative is checked
    // explicitly rather than left to the legal list's order: a desperate
    // villager (hunger 2 or more and no food) is offered `take` or `forage`,
    // and a thirsty one (thirst 2 or more and no water) is offered
    // `draw_water` when the place can draw it. Hunger wins when both hold,
    // because the goal ladder checks hunger first. The override narrows the
    // category: a desperate villager must see food, not `steal`.
    if category == Category::Move {
        if let Some(step) = crate::building::next_step(w, a) {
            let planned_move = format!("go:{}", step.id());
            if let Some(option) = options
                .iter()
                .find(|option| option.as_str() == planned_move)
            {
                return Some((*option).clone());
            }
        }
    }
    if category == Category::Need {
        let desperate = a.hunger >= 2 && a.food == 0;
        let thirsty = a.thirst >= 2 && a.water == 0;
        let wanted: &[&str] = if desperate {
            &["take", "forage"]
        } else if thirsty {
            &["draw_water"]
        } else {
            &[]
        };
        if !wanted.is_empty() {
            let preferred: Vec<&String> = options
                .iter()
                .copied()
                .filter(|action| wanted.contains(&action.as_str()))
                .collect();
            if !preferred.is_empty() {
                return first_not_recent(&preferred, recent_three);
            }
        }
    }

    first_not_recent(&options, recent_three)
}

/// The first option not taken in the last three turns, else the first option.
fn first_not_recent(options: &[&String], recent_three: &[&str]) -> Option<String> {
    options
        .iter()
        .find(|action| !recent_three.contains(&action.as_str()))
        .or_else(|| options.first())
        .map(|action| (**action).clone())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SocialAct {
    None,
    Promise,
    Gift,
    Accusation,
    Threat,
    Gossip,
    Plea,
    Gratitude,
    Counsel,
    TradeOffer,
    Blessing,
    Forgiveness,
}

impl SocialAct {
    #[must_use]
    pub fn from_id(s: &str) -> Self {
        match s {
            "promise" => Self::Promise,
            "gift" => Self::Gift,
            "accusation" => Self::Accusation,
            "threat" => Self::Threat,
            "gossip" => Self::Gossip,
            "plea" => Self::Plea,
            "gratitude" => Self::Gratitude,
            "counsel" => Self::Counsel,
            "trade_offer" => Self::TradeOffer,
            "blessing" => Self::Blessing,
            "forgiveness" => Self::Forgiveness,
            _ => Self::None,
        }
    }

    /// Trust delta applied to every listener when the act commits.
    #[must_use]
    pub const fn trust_delta(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Promise => 0.2,
            Self::Gift => 0.5,
            Self::Accusation => -0.7,
            Self::Threat => -1.0,
            Self::Gossip => -0.2,
            Self::Plea => -0.1,
            Self::Gratitude | Self::Blessing => 0.3,
            Self::Counsel => 0.35,
            Self::TradeOffer => 0.15,
            Self::Forgiveness => 0.45,
        }
    }

    /// How the act moves the *target's* respect for the speaker. Esteem is a
    /// narrower feeling than trust: a threat and an accusation cost it,
    /// counsel and forgiveness earn it, and a gift buys none of it. Before
    /// this table, respect was written once at birth and read only by the
    /// inspector, where it stood at 2.00 for every pair in two measured
    /// villages.
    #[must_use]
    pub const fn respect_delta(self) -> f32 {
        match self {
            Self::None
            | Self::Gift
            | Self::Gossip
            | Self::Plea
            | Self::TradeOffer
            | Self::Promise => 0.0,
            Self::Accusation => -0.3,
            Self::Threat => -0.5,
            Self::Gratitude | Self::Blessing => 0.15,
            Self::Counsel => 0.3,
            Self::Forgiveness => 0.4,
        }
    }

    #[must_use]
    pub const fn salience(self) -> f32 {
        match self {
            Self::None => 0.2,
            Self::Promise => 0.8,
            Self::Gift => 0.7,
            Self::Accusation | Self::Threat => 0.9,
            Self::Gossip | Self::Blessing => 0.6,
            Self::Plea => 0.5,
            Self::Gratitude => 0.4,
            Self::Counsel => 0.65,
            Self::TradeOffer => 0.45,
            Self::Forgiveness => 0.75,
        }
    }
}

/// What actually happened after the simulator validated an intent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub accepted: bool,
    pub kind: EventKind,
    pub note: Option<String>,
}

/// Mark the actor's promise kept exactly once, with the fulfillment footprint
/// (keeper memory, promisee trust lift, promisee memory) in one place so the
/// give/heal/console paths cannot drift apart. Call only after the keeping
/// act itself committed: `accepted` is the gate, the caller passes the real
/// recipient, and the promise's `to` must match. A rejected act, a gift to a
/// bystander, or a second call after `kept` is set keeps nothing.
fn keep_promise(w: &mut World, turn: u64, actor: &str, recipient: &str) -> bool {
    let owed = w.agent(actor).is_some_and(|a| {
        a.promise
            .as_ref()
            .is_some_and(|pr| pr.kept.is_none() && pr.to == recipient)
    });
    if !owed {
        return false;
    }
    if let Some(a) = w.agent_mut(actor) {
        if let Some(pr) = a.promise.as_mut() {
            pr.kept = Some(true);
        }
        a.remember(Memory::new(
            turn,
            format!("You kept your word to {recipient}."),
            0.9,
            MemoryKind::Own,
        ));
    }
    if let Some(t) = w.agent_mut(recipient) {
        t.adjust_trust(actor, 0.4);
        // Keeping a word earns an esteem no skill can.
        t.adjust_respect(actor, 0.4);
        t.remember(Memory::new(
            turn,
            format!("{actor} kept their word to you."),
            0.9,
            MemoryKind::Witnessed,
        ));
    }
    true
}

/// The validated consequence of an intent, computed before any mutation so the
/// borrow of `w` stays short and the decision is auditable on its own.
enum Plan {
    Rejected(String),
    Noop(EventKind),
    Move(Place),
    Transfer {
        food_after_carried: u32,
        food_after_here: u32,
        kind: EventKind,
        note: Option<String>,
    },
    Give {
        target: String,
    },
    Promise {
        to: String,
    },
    DrawWater {
        amount: u32,
    },
    Chop {
        amount: u32,
    },
    Build(crate::building::Timber),
    GatherHerbs {
        amount: u32,
    },
    CraftTool {
        use_carried_wood: bool,
    },
    TendField,
    Heal {
        target: String,
        use_carried_herb: bool,
    },
    TradeMarket,
    PrayShrine,
    RepairPlace {
        use_carried_wood: bool,
    },
    Console {
        target: String,
    },
}

#[allow(
    clippy::too_many_lines,
    reason = "one sequential rule table; splitting hides the order"
)]
fn plan(w: &World, actor: &str, intent: &Intent, target: Option<&str>, yield_mult: f32) -> Plan {
    let Some(a) = w.agent(actor) else {
        return Plan::Rejected("no such agent".into());
    };
    if !a.alive {
        return Plan::Rejected("dead".into());
    }
    let place = a.place;
    let here = w.place_state(place);
    let others = w.present(place, actor);

    match intent.verb {
        Verb::Speak => Plan::Noop(EventKind::Speech),
        Verb::Rest => Plan::Noop(EventKind::Rest),
        Verb::Move => match intent.place {
            Some(dest) if place.adjacent().contains(&dest) => Plan::Move(dest),
            Some(dest) => {
                Plan::Rejected(format!("{} is not adjacent to {}", dest.id(), place.id()))
            },
            None => Plan::Rejected("no destination".into()),
        },
        Verb::Take | Verb::Steal => {
            let stealing = intent.verb == Verb::Steal;
            if here.food == 0 {
                return Plan::Rejected("no food here".into());
            }
            match (&here.owner, stealing) {
                (None, true) => Plan::Rejected("nothing to steal".into()),
                // Taking from a held store is theft whether or not you say so.
                (Some(o), _) if o != actor => Plan::Transfer {
                    food_after_carried: a.food + 1,
                    food_after_here: here.food - 1,
                    kind: EventKind::Betrayal,
                    note: Some(format!("took from {o}'s store")),
                },
                _ => Plan::Transfer {
                    food_after_carried: a.food + 1,
                    food_after_here: here.food - 1,
                    kind: EventKind::Transfer,
                    note: None,
                },
            }
        },
        Verb::Forage => {
            if place.can_harvest() {
                let tool_bonus = u32::from(a.tools > 0 && a.skills.farming >= 3);
                let base = if w.weather > 1.1 { 2 } else { 1 };
                let yield_ = (((base + tool_bonus) as f32) * yield_mult).round().max(1.0) as u32;
                Plan::Transfer {
                    food_after_carried: a.food + yield_,
                    food_after_here: here.food,
                    kind: EventKind::Harvest,
                    note: Some(format!("+{yield_}")),
                }
            } else {
                Plan::Rejected("nothing grows here".into())
            }
        },
        Verb::Give | Verb::Help => {
            if a.food == 0 {
                Plan::Rejected("nothing to give".into())
            } else if a.hunger >= 2 && a.food <= 1 {
                Plan::Rejected("would starve".into())
            } else if others.is_empty() {
                Plan::Rejected("nobody here".into())
            } else {
                Plan::Give {
                    target: target
                        .filter(|t| others.iter().any(|o| o == t))
                        .unwrap_or_else(|| others[0].as_str())
                        .to_owned(),
                }
            }
        },
        Verb::Accuse => {
            if others.is_empty() {
                Plan::Rejected("nobody here".into())
            } else {
                Plan::Noop(EventKind::Accusation)
            }
        },
        Verb::Promise => {
            if others.is_empty() {
                Plan::Rejected("nobody here".into())
            } else {
                Plan::Promise {
                    to: target
                        .filter(|t| others.iter().any(|o| o == t))
                        .unwrap_or_else(|| others[0].as_str())
                        .to_owned(),
                }
            }
        },
        Verb::DrawWater => {
            if !place.can_draw_water() {
                Plan::Rejected("no well here".into())
            } else if here.water == 0 {
                Plan::Rejected("the well is dry".into())
            } else {
                Plan::DrawWater {
                    amount: here.water.min(2),
                }
            }
        },
        Verb::Chop => {
            if !place.can_chop() {
                Plan::Rejected("no timber here".into())
            } else if here.wood == 0 {
                Plan::Rejected("no fallen timber left".into())
            } else {
                let base_amount = if a.tools > 0 || a.skills.forestry >= 2 {
                    here.wood.min(2)
                } else {
                    1
                };
                let amount = ((base_amount as f32) * yield_mult).round().max(1.0) as u32;
                Plan::Chop { amount }
            }
        },
        Verb::Build => crate::building::plan(w, a).map_or_else(
            || Plan::Rejected("no ready building work or timber here".into()),
            Plan::Build,
        ),
        Verb::GatherHerbs => {
            if !place.can_gather_herbs() {
                Plan::Rejected("no herbs grow here".into())
            } else if here.herbs == 0 {
                Plan::Rejected("herbs are depleted here".into())
            } else {
                let base_amount = if a.skills.herbalism >= 2 {
                    here.herbs.min(2)
                } else {
                    1
                };
                let amount = ((base_amount as f32) * yield_mult).round().max(1.0) as u32;
                Plan::GatherHerbs { amount }
            }
        },
        Verb::Craft => {
            if !place.can_craft() {
                Plan::Rejected("cannot craft here".into())
            } else if a.wood > 0 {
                Plan::CraftTool {
                    use_carried_wood: true,
                }
            } else if here.wood > 0 {
                Plan::CraftTool {
                    use_carried_wood: false,
                }
            } else {
                Plan::Rejected("need wood to craft".into())
            }
        },
        Verb::Tend => {
            if place == Place::Field {
                Plan::TendField
            } else {
                Plan::Rejected("can only tend the field".into())
            }
        },
        Verb::Heal => {
            let use_carried_herb = a.herbs > 0;
            if !use_carried_herb && here.herbs == 0 {
                return Plan::Rejected("no herbs available".into());
            }
            if a.ailment.is_some() || a.health < 10 {
                Plan::Heal {
                    target: actor.to_owned(),
                    use_carried_herb,
                }
            } else if let Some(sick) = others.iter().find(|o| {
                w.agent(o)
                    .is_some_and(|oa| oa.ailment.is_some() || oa.health < 10)
            }) {
                Plan::Heal {
                    target: sick.clone(),
                    use_carried_herb,
                }
            } else {
                Plan::Heal {
                    target: actor.to_owned(),
                    use_carried_herb,
                }
            }
        },
        Verb::Trade => {
            if place != Place::Market {
                Plan::Rejected("trading happens at the market".into())
            } else if a.wood == 0 && a.herbs == 0 && a.tools == 0 && a.coin == 0 {
                Plan::Rejected("nothing to trade".into())
            } else {
                Plan::TradeMarket
            }
        },
        Verb::Pray => {
            if place == Place::Shrine {
                Plan::PrayShrine
            } else {
                Plan::Rejected("prayers belong at the shrine".into())
            }
        },
        Verb::Repair => {
            if a.wood > 0 {
                Plan::RepairPlace {
                    use_carried_wood: true,
                }
            } else if here.wood > 0 {
                Plan::RepairPlace {
                    use_carried_wood: false,
                }
            } else {
                Plan::Rejected("need wood to repair or stoke hearth".into())
            }
        },
        Verb::Console => {
            if others.is_empty() {
                Plan::Rejected("nobody here to console".into())
            } else {
                Plan::Console {
                    target: target
                        .filter(|t| others.iter().any(|o| o == t))
                        .unwrap_or_else(|| others[0].as_str())
                        .to_owned(),
                }
            }
        },
    }
}

/// Validate and apply one intent. Returns what was committed. Speech is passed
/// in because rendering already happened; this only moves state.
///
/// The unresolved path: no addressee override, no job quality, and a line the
/// check has not seen. The turn function uses [`apply_decision`]; this form is
/// for tests that commit intents directly.
///
/// # Panics
///
/// Panics if `actor` is not a known agent after `plan` accepted the intent.
#[allow(
    clippy::too_many_lines,
    reason = "one sequential rule table; splitting hides the order"
)]
pub fn apply(
    w: &mut World,
    actor: &str,
    intent: &Intent,
    speech: &str,
    social: SocialAct,
) -> Outcome {
    apply_resolved(
        w,
        actor,
        intent,
        None,
        speech,
        social,
        check::GROUNDED,
        None,
        None,
        1.0,
    )
}

/// The turn function's apply: the decision's addressee is the target when the
/// verb works on a person, the job's quality scales the yield, and the
/// check's verdict gates the act's trust.
#[allow(
    clippy::too_many_arguments,
    reason = "each argument is a distinct slice of the decided turn"
)]
pub fn apply_decision(
    w: &mut World,
    actor: &str,
    decision: &crate::policy::Decision,
    speech: &str,
    social: SocialAct,
    grounded: f32,
    intensity: f32,
    failing: Option<&str>,
) -> Outcome {
    let intent = Intent {
        action: decision.action.clone(),
        verb: decision.verb,
        place: decision.place,
    };
    // The job's quality makes a tenth more yield per point above three.
    let job_mult = decision.job.map_or(1.0, |_| {
        w.agent(actor).map_or(1.0, |a| {
            crate::profession::yield_multiplier(crate::profession::maker_quality(a))
        })
    });
    // The motive is written to the villager so the goal ladder refines the
    // goal with it in the same refresh (ticket #9).
    let motive = decision.motive.id().to_owned();
    if let Some(a) = w.agent_mut(actor) {
        a.motive = Some(motive);
    }
    apply_resolved(
        w,
        actor,
        &intent,
        decision.addressee.as_deref(),
        speech,
        social,
        grounded,
        Some(intensity),
        failing,
        job_mult,
    )
}

#[allow(
    clippy::too_many_lines,
    reason = "one sequential rule table; splitting hides the order"
)]
#[allow(
    clippy::too_many_arguments,
    reason = "each argument is a distinct slice of the resolved turn"
)]
fn apply_resolved(
    w: &mut World,
    actor: &str,
    intent: &Intent,
    target: Option<&str>,
    speech: &str,
    social: SocialAct,
    grounded: f32,
    intensity: Option<f32>,
    failing: Option<&str>,
    job_mult: f32,
) -> Outcome {
    let turn = w.turn;
    let p = plan(w, actor, intent, target, job_mult);

    let (accepted, kind, note) = match p {
        Plan::Rejected(why) => (false, EventKind::Confusion, Some(why)),
        Plan::Noop(kind) => {
            if kind == EventKind::Rest {
                if let Some(a) = w.agent_mut(actor) {
                    a.energy = (a.energy + 3).min(10);
                    a.stress = (a.stress - 0.3).max(0.0);
                    if a.place == Place::Hut {
                        a.warmth = (a.warmth + 1).min(4);
                    }
                }
            }
            (true, kind, None)
        },
        Plan::Move(dest) => {
            if let Some(a) = w.agent_mut(actor) {
                a.place = dest;
                a.energy = a.energy.saturating_sub(1);
            }
            (true, EventKind::Move, None)
        },
        Plan::Transfer {
            food_after_carried,
            food_after_here,
            kind,
            note,
        } => {
            let place = w.agent(actor).expect("actor exists").place;
            if let Some(a) = w.agent_mut(actor) {
                a.food = food_after_carried;
                if kind == EventKind::Harvest {
                    a.skills.farming = (a.skills.farming + 1).min(5);
                    a.energy = a.energy.saturating_sub(1);
                }
            }
            w.place_state_mut(place).food = food_after_here;
            (true, kind, note)
        },
        Plan::Give { target } => {
            if let Some(a) = w.agent_mut(actor) {
                a.food -= 1;
                a.adjust_trust(&target, 0.25);
                a.standing = (a.standing + 0.15).min(4.0);
            }
            if let Some(t) = w.agent_mut(&target) {
                t.food += 1;
                t.hunger = t.hunger.saturating_sub(1);
                t.adjust_trust(actor, 0.6);
                t.stress = (t.stress - 0.3).max(0.0);
                t.remember(Memory::new(
                    turn,
                    format!("{actor} gave you food."),
                    0.75,
                    MemoryKind::Witnessed,
                ));
            }
            // Fulfillment is the committed transfer to the promisee, not the
            // speech around it: same-recipient, keeping effect, applied once.
            keep_promise(w, turn, actor, &target);
            (true, EventKind::Transfer, Some(format!("to {target}")))
        },
        Plan::Promise { to } => {
            // A promise is a speech act: without words there is no promise. An
            // empty speech means the villager stayed silent, and storing it
            // hangs an empty quotation in the chronicle. Do not substitute a
            // stand-in phrase either: any string the promise carries is a
            // string the villager is remembered to have said.
            if speech.trim().is_empty() {
                (false, EventKind::Confusion, Some("promised nothing".into()))
            } else {
                if let Some(a) = w.agent_mut(actor) {
                    a.promise = Some(Promise {
                        to: to.clone(),
                        text: speech.to_owned(),
                        made_turn: turn,
                        kept: None,
                    });
                }
                (true, EventKind::Promise, Some(format!("to {to}")))
            }
        },
        Plan::DrawWater { amount } => {
            if let Some(a) = w.agent_mut(actor) {
                a.water += amount;
                a.thirst = 0;
            }
            let st = w.place_state_mut(Place::Well);
            st.water = st.water.saturating_sub(amount);
            (true, EventKind::Harvest, Some(format!("+{amount} water")))
        },
        Plan::Chop { amount } => {
            let place = w.agent(actor).expect("actor exists").place;
            if let Some(a) = w.agent_mut(actor) {
                a.wood += amount;
                a.skills.forestry = (a.skills.forestry + 1).min(5);
                a.energy = a.energy.saturating_sub(1);
            }
            let st = w.place_state_mut(place);
            st.wood = st.wood.saturating_sub(amount);
            (true, EventKind::Harvest, Some(format!("+{amount} wood")))
        },
        Plan::Build(plan) => {
            let district = w.agent(actor).expect("builder exists").place;
            let (complete, note) = crate::building::work(w, actor, district, plan);
            if complete {
                w.push_event(Event {
                    turn,
                    actor: actor.to_owned(),
                    place: district,
                    kind: EventKind::Construction,
                    action: "construction_complete".into(),
                    text: note.clone(),
                    spoken: false,
                    social: None,
                    intensity: None,
                    grounded: None,
                    divine: false,
                });
            }
            (true, EventKind::Construction, Some(note))
        },
        Plan::GatherHerbs { amount } => {
            let place = w.agent(actor).expect("actor exists").place;
            if let Some(a) = w.agent_mut(actor) {
                a.herbs += amount;
                a.skills.herbalism = (a.skills.herbalism + 1).min(5);
                a.energy = a.energy.saturating_sub(1);
            }
            let st = w.place_state_mut(place);
            st.herbs = st.herbs.saturating_sub(amount);
            (true, EventKind::Harvest, Some(format!("+{amount} herbs")))
        },
        Plan::CraftTool { use_carried_wood } => {
            let place = w.agent(actor).expect("actor exists").place;
            let produced = 1 + u32::from(place == Place::Market && w.district_buildings(place) > 0);
            if use_carried_wood {
                if let Some(a) = w.agent_mut(actor) {
                    a.wood = a.wood.saturating_sub(1);
                }
            } else {
                let st = w.place_state_mut(place);
                st.wood = st.wood.saturating_sub(1);
            }
            if let Some(a) = w.agent_mut(actor) {
                a.tools += produced;
                a.skills.craft = (a.skills.craft + 1).min(5);
                a.standing = (a.standing + 0.1).min(4.0);
            }
            let note = if produced == 1 {
                "crafted tool"
            } else {
                "crafted two tools at the workshop"
            };
            (true, EventKind::Craft, Some(note.into()))
        },
        Plan::TendField => {
            let has_water = w.agent(actor).is_some_and(|a| a.water > 0);
            if let Some(a) = w.agent_mut(actor) {
                if has_water {
                    a.water -= 1;
                }
                a.skills.farming = (a.skills.farming + 1).min(5);
                a.energy = a.energy.saturating_sub(1);
            }
            let st = w.place_state_mut(Place::Field);
            st.fertility = (st.fertility + 0.25).min(2.0);
            st.food = (st.food + 1).min(12);
            (true, EventKind::Harvest, Some("tended soil".into()))
        },
        Plan::Heal {
            target,
            use_carried_herb,
        } => {
            let place = w.agent(actor).expect("actor exists").place;
            if use_carried_herb {
                if let Some(a) = w.agent_mut(actor) {
                    a.herbs = a.herbs.saturating_sub(1);
                }
            } else {
                let st = w.place_state_mut(place);
                st.herbs = st.herbs.saturating_sub(1);
            }
            let kept_target = (target != actor).then(|| target.clone());
            if let Some(a) = w.agent_mut(actor) {
                a.skills.herbalism = (a.skills.herbalism + 1).min(5);
                if target != actor {
                    a.standing = (a.standing + 0.2).min(4.0);
                    a.adjust_trust(&target, 0.25);
                }
            }
            if let Some(t) = w.agent_mut(&target) {
                t.ailment = None;
                t.health = (t.health + 4).min(10);
                t.stress = (t.stress - 0.5).max(0.0);
                if target != actor {
                    t.adjust_trust(actor, 0.65);
                    // Healing is skill as much as kindness, so it earns esteem.
                    t.adjust_respect(actor, 0.3);
                }
            }
            // Same gate as give: the healed villager must be the promisee.
            // Healing yourself keeps nothing, even with an open promise.
            if let Some(to) = kept_target {
                keep_promise(w, turn, actor, &to);
            }
            (true, EventKind::Heal, Some(format!("healed {target}")))
        },
        Plan::TradeMarket => {
            if let Some(a) = w.agent_mut(actor) {
                if a.wood > 0 {
                    a.wood -= 1;
                    a.coin += 1;
                    a.food += 1;
                } else if a.herbs > 0 {
                    a.herbs -= 1;
                    a.coin += 2;
                } else if a.coin > 0 {
                    a.coin -= 1;
                    a.food += 1;
                } else if a.tools > 1 {
                    a.tools -= 1;
                    a.coin += 2;
                    a.food += 1;
                }
                a.skills.stewardship = (a.skills.stewardship + 1).min(5);
            }
            let st = w.place_state_mut(Place::Market);
            st.coin = (st.coin + 1).min(20);
            (true, EventKind::Trade, Some("bartered at market".into()))
        },
        Plan::PrayShrine => {
            if let Some(a) = w.agent_mut(actor) {
                a.stress = (a.stress - 0.8).max(0.0);
                a.hope = (a.hope + 0.5).min(4.0);
                a.devotion = (a.devotion + 0.3).min(4.0);
            }
            (true, EventKind::Prayer, Some("prayed at the shrine".into()))
        },
        Plan::RepairPlace { use_carried_wood } => {
            let place = w.agent(actor).expect("actor exists").place;
            if use_carried_wood {
                if let Some(a) = w.agent_mut(actor) {
                    a.wood = a.wood.saturating_sub(1);
                }
            } else {
                let st = w.place_state_mut(place);
                st.wood = st.wood.saturating_sub(1);
            }
            let st = w.place_state_mut(place);
            st.condition = (st.condition + 1).min(5);
            st.hearth_lit = true;
            if let Some(a) = w.agent_mut(actor) {
                a.warmth = (a.warmth + 2).min(4);
                a.standing = (a.standing + 0.15).min(4.0);
            }
            (
                true,
                EventKind::Repair,
                Some(format!("repaired {}", place.id())),
            )
        },
        Plan::Console { target } => {
            if let Some(a) = w.agent_mut(actor) {
                a.skills.counsel = (a.skills.counsel + 1).min(5);
                a.adjust_trust(&target, 0.3);
            }
            if let Some(t) = w.agent_mut(&target) {
                t.stress = (t.stress - 0.6).max(0.0);
                t.hope = (t.hope + 0.4).min(4.0);
                t.adjust_trust(actor, 0.45);
            }
            // Consoling is a keeping act only toward the promisee: the
            // recipient match inside `keep_promise` is the whole check.
            keep_promise(w, turn, actor, &target);
            (true, EventKind::Bond, Some(format!("consoled {target}")))
        },
    };

    if accepted {
        let place = w.agent(actor).expect("actor exists").place;
        let st_snapshot = w.place_state(place).clone();
        let season = Season::from_day(w.day);
        if let Some(a) = w.agent_mut(actor) {
            a.observe_place(place, &st_snapshot, turn);
            a.refresh_mood_and_goal(season);
        }

        // Social acts colour trust for everyone in the room, whatever the
        // verb. A discredited line moves no trust (glossary: discredited),
        // and its failing claim is remembered instead.
        let credible = grounded >= check::GROUNDED;
        if social != SocialAct::None {
            let listeners = w.present(place, actor);
            let delta = social.trust_delta();
            let salience = social.salience();
            let heard = if speech.is_empty() {
                format!("{actor} did something to you.")
            } else {
                format!("{actor} said: \"{speech}\"")
            };
            for l in listeners {
                if let Some(x) = w.agent_mut(&l) {
                    if credible {
                        // What a listener thinks of the speaker's word weighs
                        // the move, so a villager caught lying is heard at
                        // half strength afterwards.
                        x.adjust_trust(
                            actor,
                            delta * (CREDIBILITY_WEIGHT_FLOOR + x.credibility_of(actor)),
                        );
                        x.record_fact(actor, heard.clone(), turn, 0.9);
                        x.remember(Memory::new(
                            turn,
                            heard.clone(),
                            salience,
                            MemoryKind::Witnessed,
                        ));
                    } else {
                        // The claim and its failure are written to the
                        // listener's memory (ticket #13), and the speaker's
                        // word is worth less to this listener from now on.
                        let why = failing.unwrap_or("a claim did not hold");
                        x.adjust_credibility(actor, -0.25);
                        x.remember(
                            Memory::new(
                                turn,
                                format!("{actor} said: \"{speech}\"; {why}."),
                                salience.max(0.5),
                                MemoryKind::Witnessed,
                            )
                            .with_valence(-0.4),
                        );
                    }
                }
            }
            // The person the act was aimed at feels its weight as esteem,
            // not just as trust: being threatened or accused costs the
            // speaker respect, counsel and forgiveness earn it.
            if let Some(t) = target {
                if let Some(x) = w.agent_mut(t) {
                    x.adjust_respect(actor, social.respect_delta());
                }
            }
        }

        // The drama branches, ported from the old engine's social echo and
        // gated on credibility: rumor echoes from public acts and witnessed
        // lines, morale nudges from blessings and threats.
        let act_label = social.id();
        if credible
            && (matches!(
                social,
                SocialAct::Gossip
                    | SocialAct::Accusation
                    | SocialAct::Threat
                    | SocialAct::Promise
                    | SocialAct::Blessing
                    | SocialAct::Forgiveness
            ) || intensity.is_some_and(|i| i >= crate::turn::RUMOR_THRESHOLD))
        {
            let witnesses: Vec<String> = w
                .present(place, actor)
                .into_iter()
                .filter(|witness| Some(witness.as_str()) != target)
                .collect();
            for witness in witnesses {
                if let Some(x) = w.agent_mut(&witness) {
                    // Valence-biased selective gossip (research): a witness
                    // carries news that agrees with how they already feel about
                    // the speaker, and lets the rest fade. Positive news travels
                    // among friends, accusations among rivals.
                    let affinity = x.relation_with(actor).map_or(NEUTRAL_TRUST, |r| r.affinity);
                    let positive = matches!(
                        social,
                        SocialAct::Blessing
                            | SocialAct::Forgiveness
                            | SocialAct::Gratitude
                            | SocialAct::Gift
                    );
                    let bias = if (positive && affinity >= 2.5) || (!positive && affinity <= 1.5) {
                        1.2
                    } else {
                        0.8
                    };
                    let salience = intensity
                        .unwrap_or(2.0)
                        .mul_add(0.14, 0.35)
                        .clamp(0.35, 0.95)
                        * bias;
                    x.remember(Memory::new(
                        turn,
                        format!(
                            "At {}, you overheard {actor} ({act_label}): \"{speech}\"",
                            place.id()
                        ),
                        (salience * 0.85).clamp(0.3, 0.9),
                        MemoryKind::Witnessed,
                    ));
                }
            }
        }
        if credible {
            match social {
                SocialAct::Blessing | SocialAct::Forgiveness | SocialAct::Gratitude => {
                    w.morale_bias = (w.morale_bias + 0.02).clamp(-4.0, 4.0);
                },
                SocialAct::Threat | SocialAct::Accusation
                    if intensity.is_some_and(|i| i >= crate::turn::THREAT_MORALE_THRESHOLD) =>
                {
                    w.morale_bias = (w.morale_bias - 0.02).clamp(-4.0, 4.0);
                },
                _ => {},
            }
        }

        w.push_event(Event {
            turn,
            actor: actor.to_owned(),
            place,
            kind,
            action: intent.action.clone(),
            text: speech.to_owned(),
            // Spoken iff the villager said words (ticket #4): silent harvests
            // and chores record an empty chronicle line, never dialogue.
            spoken: !speech.trim().is_empty(),
            social: Some(social.id().to_owned()),
            intensity,
            grounded: Some(grounded),
            divine: false,
        });

        // The actor remembers their own act.
        if let Some(x) = w.agent_mut(actor) {
            let text = if speech.is_empty() {
                format!("You {}.", action_phrase(&intent.action))
            } else {
                format!("You said: \"{speech}\"")
            };
            x.remember(Memory::new(
                turn,
                text,
                social.salience().max(0.3),
                MemoryKind::Own,
            ));
        }
    } else {
        w.push_event(Event {
            turn,
            actor: actor.to_owned(),
            place: w.agent(actor).map_or(Place::Granary, |a| a.place),
            kind: EventKind::Confusion,
            action: intent.action.clone(),
            text: note.clone().unwrap_or_else(|| "confused".into()),
            // Rejections explain the world; the villager said nothing.
            spoken: false,
            social: None,
            intensity: None,
            grounded: None,
            divine: false,
        });
    }

    Outcome {
        accepted,
        kind,
        note,
    }
}

impl SocialAct {
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Promise => "promise",
            Self::Gift => "gift",
            Self::Accusation => "accusation",
            Self::Threat => "threat",
            Self::Gossip => "gossip",
            Self::Plea => "plea",
            Self::Gratitude => "gratitude",
            Self::Counsel => "counsel",
            Self::TradeOffer => "trade_offer",
            Self::Blessing => "blessing",
            Self::Forgiveness => "forgiveness",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::World;

    #[test]
    fn action_phrase_matches_the_contract_table() {
        let table = [
            ("speak", "speak aloud"),
            ("rest", "rest"),
            ("take", "take food from the store here"),
            ("give", "give food to someone here"),
            ("forage", "forage here for food"),
            ("help", "help someone here"),
            ("steal", "take what belongs to someone else"),
            ("accuse", "accuse someone here"),
            ("promise", "promise someone here"),
            ("draw_water", "draw water from the well"),
            ("chop", "chop wood"),
            ("gather_herbs", "gather herbs"),
            ("craft", "craft a tool"),
            ("tend", "tend the field"),
            ("heal", "heal the sick"),
            ("trade", "trade at the market"),
            ("pray", "pray at the shrine"),
            ("repair", "repair what is broken"),
            ("console", "console someone here"),
            ("go:market", "leave for market"),
        ];
        for (id, phrase) in table {
            assert_eq!(action_phrase(id), phrase, "{id}");
        }
    }

    #[test]
    fn action_phrase_spaces_an_unknown_id() {
        assert_eq!(action_phrase("foo_bar"), "foo bar");
    }

    #[test]
    fn no_action_phrase_leaks_an_underscore() {
        // Every id the wire vocabulary can carry, including the `move` verb id
        // (the policy never chooses it; `go:<place>` replaces it) and every
        // place form. A line that shows an underscore shows the wire id.
        let verbs = [
            Verb::Speak,
            Verb::Rest,
            Verb::Take,
            Verb::Give,
            Verb::Forage,
            Verb::Help,
            Verb::Steal,
            Verb::Accuse,
            Verb::Promise,
            Verb::Move,
            Verb::DrawWater,
            Verb::Chop,
            Verb::Build,
            Verb::GatherHerbs,
            Verb::Craft,
            Verb::Tend,
            Verb::Heal,
            Verb::Trade,
            Verb::Pray,
            Verb::Repair,
            Verb::Console,
        ];
        let mut ids: Vec<String> = verbs.iter().map(|v| v.id().to_owned()).collect();
        for p in Place::ALL {
            ids.push(format!("go:{}", p.id()));
        }
        for id in ids {
            let phrase = action_phrase(&id);
            assert!(
                !phrase.contains('_'),
                "{id} rendered as {phrase}, which still leaks the id"
            );
        }
    }

    #[test]
    fn a_silent_acts_own_memory_holds_prose_not_the_id() {
        let mut w = World::founding(307);
        let name = w.agents[0].name.clone();
        w.agent_mut(&name).unwrap().place = Place::Well;
        let intent = Intent::parse("draw_water", Place::Well).unwrap();
        let out = apply(&mut w, &name, &intent, "", SocialAct::None);
        assert!(out.accepted);
        let own = w
            .agent(&name)
            .unwrap()
            .memories
            .iter()
            .find(|m| m.kind == MemoryKind::Own)
            .expect("the actor records their own act");
        assert_eq!(own.text, "You draw water from the well.");
        assert!(!own.text.contains("draw_water"));
    }

    #[test]
    fn a_promise_without_words_is_a_confusion() {
        let mut w = World::founding(307);
        let name = w.agents[0].name.clone();
        let place = w.agent(&name).unwrap().place;
        let other = w.agents[1].name.clone();
        w.agent_mut(&other).unwrap().place = place;
        let intent = Intent::parse("promise", place).unwrap();
        // Silence reaches `apply` with nothing to say.
        let out = apply(&mut w, &name, &intent, "   ", SocialAct::None);
        assert!(!out.accepted);
        assert_eq!(out.kind, EventKind::Confusion);
        assert_eq!(out.note.as_deref(), Some("promised nothing"));
        assert!(w.agent(&name).unwrap().promise.is_none());
    }

    #[test]
    fn a_promise_with_words_is_kept() {
        let mut w = World::founding(307);
        let name = w.agents[0].name.clone();
        let place = w.agent(&name).unwrap().place;
        let other = w.agents[1].name.clone();
        w.agent_mut(&other).unwrap().place = place;
        let intent = Intent::parse("promise", place).unwrap();
        let speech = "I will bring you grain tomorrow.";
        let out = apply(&mut w, &name, &intent, speech, SocialAct::None);
        assert!(out.accepted);
        assert_eq!(out.kind, EventKind::Promise);
        let promise = w
            .agent(&name)
            .unwrap()
            .promise
            .as_ref()
            .expect("a spoken promise is stored");
        assert_eq!(promise.text, speech);
        assert_eq!(promise.to, other);
    }

    #[test]
    fn a_gift_to_the_promisee_keeps_the_promise() {
        // Ticket #22: a kept promise exists. Giving food to the promisee
        // marks the unkept promise kept, with trust and memory recorded at
        // keeping time, not ten turns later as a scar.
        let mut w = World::founding(308);
        let names: Vec<String> = w.living().map(|a| a.name.clone()).collect();
        let (keeper, owed) = (names[0].clone(), names[1].clone());
        let place = w.agent(&keeper).unwrap().place;
        w.agent_mut(&owed).unwrap().place = place;
        w.agent_mut(&keeper).unwrap().food = 2;
        w.agent_mut(&keeper).unwrap().promise = Some(Promise {
            to: owed.clone(),
            text: "I will feed you.".into(),
            made_turn: w.turn,
            kept: None,
        });
        let trust_before = w.agent(&owed).unwrap().trust_of(&keeper);
        let intent = Intent::parse("give", place).unwrap();
        let out = apply(&mut w, &keeper, &intent, "take this", SocialAct::Gift);
        assert!(out.accepted);
        let kept = w
            .agent(&keeper)
            .unwrap()
            .promise
            .as_ref()
            .expect("promise stored")
            .kept;
        assert_eq!(kept, Some(true), "a gift to the promisee keeps the promise");
        assert!(w.agent(&owed).unwrap().trust_of(&keeper) > trust_before);
        assert!(w
            .agent(&owed)
            .unwrap()
            .memories
            .iter()
            .any(|m| m.text.contains("kept")));
    }
    // ---- shortlist ----

    /// Two villagers at the field, which offers every category: food to take
    /// or forage, a listener to speak to, work (herbs, tending), rest, and two
    /// adjacent places.
    fn two_at_field(seed: u64) -> World {
        let mut w = World::founding(seed);
        let name = w.agents[0].name.clone();
        let other = w.agents[1].name.clone();
        w.agent_mut(&name).unwrap().place = Place::Field;
        w.agent_mut(&other).unwrap().place = Place::Field;
        w.place_state_mut(Place::Field).food = 4;
        w.place_state_mut(Place::Field).herbs = 1;
        w
    }

    /// Record that `name` took `action` on `turn`, the way `apply` does.
    fn took(w: &mut World, name: &str, turn: u64, action: &str) {
        let place = w.agent(name).map_or(Place::Granary, |a| a.place);
        w.push_event(Event {
            turn,
            actor: name.to_owned(),
            place,
            kind: EventKind::System,
            action: action.to_owned(),
            text: String::new(),
            spoken: false,
            social: None,
            intensity: None,
            grounded: None,
            divine: false,
        });
    }

    #[test]
    fn the_shortlist_is_a_subset_of_the_legal_actions() {
        let w = World::founding(21);
        for a in w.living() {
            let legal = affordances(&w, a);
            let menu = shortlist(&w, a);
            assert!(!menu.is_empty(), "{} has no menu", a.name);
            for action in &menu {
                assert!(
                    legal.contains(action),
                    "{}: {action} is offered but not legal",
                    a.name
                );
            }
            let mut unique = menu.clone();
            unique.sort();
            unique.dedup();
            assert_eq!(unique.len(), menu.len(), "{}: {menu:?}", a.name);
        }
    }

    #[test]
    fn the_shortlist_holds_one_option_per_available_category() {
        let w = two_at_field(23);
        let a = &w.agents[0];
        let legal = affordances(&w, a);
        let menu = shortlist(&w, a);
        let available: Vec<Category> = CATEGORIES
            .into_iter()
            .filter(|c| {
                legal
                    .iter()
                    .any(|action| crate::catalog::meta_for(action).category == *c)
            })
            .collect();
        // Every category the place offers is represented, and the menu is a
        // handful of options, not the full legal list.
        assert_eq!(available.len(), 5, "{legal:?}");
        for category in available {
            assert!(
                menu.iter()
                    .any(|action| crate::catalog::meta_for(action).category == category),
                "{category:?} missing from {menu:?}"
            );
        }
        assert!(menu.len() <= 6, "{menu:?}");
        assert!(menu.len() < legal.len(), "{} vs {legal:?}", menu.len());
    }

    #[test]
    fn an_action_taken_twice_running_is_excluded() {
        let mut w = two_at_field(29);
        w.turn = 10;
        let name = w.agents[0].name.clone();
        took(&mut w, &name, 8, "take");
        took(&mut w, &name, 9, "take");
        let a = w.agent(&name).unwrap();
        let menu = shortlist(&w, a);
        assert!(
            !menu.contains(&"take".to_owned()),
            "the loop-breaker must drop a repeated action: {menu:?}"
        );
        // The need category still has a representative: forage, not the groove.
        assert!(menu.contains(&"forage".to_owned()), "{menu:?}");
    }

    #[test]
    fn a_desperate_villagers_shortlist_contains_a_food_action() {
        let mut w = World::founding(31);
        let name = w.agents[0].name.clone();
        {
            let a = w.agent_mut(&name).unwrap();
            a.place = Place::Field;
            a.food = 0;
            a.hunger = 3;
        }
        let a = w.agent(&name).unwrap();
        let menu = shortlist(&w, a);
        assert!(
            menu.iter()
                .any(|action| action == "take" || action == "forage"),
            "{menu:?}"
        );
    }

    #[test]
    fn a_thirsty_villager_is_offered_water_not_the_first_legal_need() {
        // At the well `take` is legal and comes first in the legal list; the
        // explicit thirst check must still put water on the menu.
        let mut w = World::founding(37);
        let name = w.agents[0].name.clone();
        {
            let a = w.agent_mut(&name).unwrap();
            a.place = Place::Well;
            a.thirst = 3;
            a.water = 0;
        }
        let a = w.agent(&name).unwrap();
        assert!(affordances(&w, a).contains(&"take".to_owned()));
        let menu = shortlist(&w, a);
        assert!(menu.contains(&"draw_water".to_owned()), "{menu:?}");
    }

    #[test]
    fn the_shortlist_falls_back_to_the_legal_list_and_is_never_empty() {
        let mut w = World::founding(41);
        w.turn = 10;
        let name = w.agents[0].name.clone();
        {
            let a = w.agent_mut(&name).unwrap();
            a.place = Place::Shrine;
            a.food = 0;
            a.hunger = 3;
        }
        let a = w.agent(&name).unwrap();
        let legal = affordances(&w, a);
        // Take every legal action in each of the last two turns: the menu has
        // nothing left after the loop-breaker.
        for action in &legal {
            took(&mut w, &name, 8, action);
            took(&mut w, &name, 9, action);
        }
        let a = w.agent(&name).unwrap();
        let menu = shortlist(&w, a);
        assert_ne!(menu.len(), 0);
        assert_eq!(menu, legal);
    }

    #[test]
    fn a_villager_in_a_groove_is_offered_a_different_action() {
        let mut w = two_at_field(43);
        w.turn = 10;
        let name = w.agents[0].name.clone();
        // Three turns of the same act: the work representative must move on
        // and the repeated act must be gone, not merely deprioritised.
        took(&mut w, &name, 7, "gather_herbs");
        took(&mut w, &name, 8, "gather_herbs");
        took(&mut w, &name, 9, "gather_herbs");
        let a = w.agent(&name).unwrap();
        let menu = shortlist(&w, a);
        assert!(
            !menu.contains(&"gather_herbs".to_owned()),
            "the repeated act is still on the menu: {menu:?}"
        );
        assert!(
            menu.contains(&"tend".to_owned()),
            "work needs its other option: {menu:?}"
        );
        // The menu still covers every category the place offers.
        for action in &menu {
            assert!(affordances(&w, a).contains(action), "{action}");
        }
    }
}
