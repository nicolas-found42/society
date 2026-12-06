//! Exact state changes across a committed turn. Recovery applies stored data
//! directly, independent of the version of the rules that produced it.

use std::borrow::Cow;
use std::ops::Range;

use serde::ser::SerializeTuple;
use serde::{Deserialize, Serialize, Serializer};

use crate::agent_lists::{AgentLists, ListPatch};
use crate::town::delta::{CensusAnchor, CensusUpdate};
use crate::{
    Agent, Building, Event, EventHistory, Fact, FactHistory, Place, PlaceState, Rng, WeatherKind,
    World,
};

type FactInvalidation = (usize, Option<u64>);

#[derive(Debug)]
struct FactAnchor {
    len: usize,
    live: Range<usize>,
}

/// Captured immediately before advancing one turn under the world lock.
#[derive(Debug)]
pub struct SaveAnchor {
    turn: u64,
    events: usize,
    agents: Vec<FactAnchor>,
    live_facts: Vec<FactInvalidation>,
    district_starts: [usize; Place::ALL.len()],
    census_year: u64,
    census: Option<CensusAnchor>,
}

impl SaveAnchor {
    #[must_use]
    pub fn capture(world: &World) -> Self {
        // Size the shared buffer from the warm caches without scanning any
        // cold history twice. Cold agents can extend it once their facts load.
        let cached_facts = world
            .agents
            .iter()
            .filter_map(|agent| agent.cached_live_fact_offsets(world.turn))
            .map(<[usize]>::len)
            .sum();
        let mut live_facts = Vec::with_capacity(cached_facts);
        let agents = world
            .agents
            .iter()
            .map(|agent| {
                let start = live_facts.len();
                live_facts.extend(
                    agent
                        .live_fact_offsets(world.turn)
                        .iter()
                        .map(|&index| (index, agent.facts.invalid_at(index))),
                );
                FactAnchor {
                    len: agent.facts.len(),
                    live: start..live_facts.len(),
                }
            })
            .collect();
        Self {
            turn: world.turn,
            events: world.events.len(),
            agents,
            live_facts,
            district_starts: Place::ALL.map(|place| world.buildings.completed_at(place)),
            census_year: world.town.census_year(),
            census: CensusAnchor::capture(&world.town, world.turn),
        }
    }

    #[must_use]
    pub const fn turn(&self) -> u64 {
        self.turn
    }
}

/// Agent lists from the last durable world. A successful append advances them
/// by the same edits it wrote to disk.
#[derive(Debug)]
pub struct TurnSaveBaseline {
    seed: u64,
    turn: u64,
    agents: Vec<Option<AgentLists>>,
}

impl TurnSaveBaseline {
    #[must_use]
    pub fn capture(world: &World) -> Self {
        Self {
            seed: world.seed,
            turn: world.turn,
            agents: world
                .agents
                .iter()
                .map(|agent| {
                    // An older file can have a value outside f32's range. Keep
                    // validating its entire agent until a valid state is written.
                    agent
                        .current_floats_are_finite()
                        .then(|| AgentLists::capture(agent))
                })
                .collect(),
        }
    }

    /// Advance the baseline with an update produced from it, after that update
    /// has been durably appended.
    pub fn advance(&mut self, delta: &TurnDelta<'_>) {
        debug_assert_eq!(self.seed, delta.seed);
        debug_assert_eq!(self.turn.checked_add(1), Some(delta.turn));
        for (index, update) in delta.agents.iter().enumerate() {
            if let Some(state) = &update.state {
                let lists = AgentLists::capture(state);
                if let Some(old) = self.agents.get_mut(index) {
                    *old = Some(lists);
                } else {
                    self.agents.push(Some(lists));
                }
            } else if let (Some(Some(old)), Some(patch)) =
                (self.agents.get_mut(index), &update.patch)
            {
                old.advance(&patch.lists);
            }
        }
        self.turn = delta.turn;
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct AgentPatch<'a> {
    state: AgentPatchState<'a>,
    lists: ListPatch<'a>,
}

#[derive(Debug)]
enum AgentPatchState<'a> {
    Borrowed(&'a Agent),
    Decoded(Box<Agent>),
}

impl AgentPatchState<'_> {
    fn agent(&self) -> &Agent {
        match self {
            Self::Borrowed(agent) => agent,
            Self::Decoded(agent) => agent,
        }
    }
}

impl<'de> Deserialize<'de> for AgentPatchState<'_> {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        Box::deserialize(input).map(Self::Decoded)
    }
}

impl Serialize for AgentPatchState<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Borrowed(agent) => serialize_agent_patch_state(agent, serializer),
            Self::Decoded(agent) => agent.serialize(serializer),
        }
    }
}

fn serialize_agent_patch_state<S: Serializer>(
    agent: &Agent,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    // Agent's derived deserializer accepts fields in declaration order.
    // Lists and historical facts travel separately in AgentUpdate.
    let empty: [(); 0] = [];
    let mut row = serializer.serialize_tuple(41)?;
    row.serialize_element(&agent.name)?;
    row.serialize_element(&agent.persona)?;
    row.serialize_element(&agent.place)?;
    row.serialize_element(&agent.food)?;
    row.serialize_element(&agent.hunger)?;
    row.serialize_element(&agent.starving_turns)?;
    row.serialize_element(&agent.standing)?;
    row.serialize_element(&agent.alive)?;
    row.serialize_element(&empty)?; // trust
    row.serialize_element(&empty)?; // memories
    row.serialize_element(&agent.promise)?;
    row.serialize_element(&agent.born_turn)?;
    row.serialize_element(&agent.generation)?;
    row.serialize_element(&agent.parents)?;
    row.serialize_element(&agent.water)?;
    row.serialize_element(&agent.wood)?;
    row.serialize_element(&agent.herbs)?;
    row.serialize_element(&agent.tools)?;
    row.serialize_element(&agent.coin)?;
    row.serialize_element(&agent.thirst)?;
    row.serialize_element(&agent.energy)?;
    row.serialize_element(&agent.warmth)?;
    row.serialize_element(&agent.health)?;
    row.serialize_element(&agent.ailment)?;
    row.serialize_element(&agent.role)?;
    row.serialize_element(&agent.skills)?;
    row.serialize_element(&agent.mood)?;
    row.serialize_element(&agent.stress)?;
    row.serialize_element(&agent.hope)?;
    row.serialize_element(&agent.devotion)?;
    row.serialize_element(&agent.current_goal)?;
    row.serialize_element(&agent.explicit_goal)?;
    row.serialize_element(&agent.motive)?;
    row.serialize_element(&agent.opinion)?;
    row.serialize_element(&agent.partner)?;
    row.serialize_element(&empty)?; // relations
    row.serialize_element(&empty)?; // beliefs
    row.serialize_element(&empty)?; // facts
    row.serialize_element(&agent.reflection_poignancy)?;
    row.serialize_element(&agent.evicted_memories)?;
    row.serialize_element(&empty)?; // line ledger
    row.end()
}

impl AgentPatch<'_> {
    fn matches(&self, old: &Agent) -> bool {
        self.lists.matches(old)
            && match &self.state {
                AgentPatchState::Borrowed(_) => true,
                AgentPatchState::Decoded(state) => {
                    state.facts.is_empty()
                        && state.memories.is_empty()
                        && state.relations.is_empty()
                        && state.beliefs.is_empty()
                        && state.trust.is_empty()
                        && state.line_ledger.is_empty()
                },
            }
    }

    fn finite(&self) -> bool {
        let state_is_finite = match &self.state {
            AgentPatchState::Borrowed(agent) => agent.scalar_floats_are_finite(),
            AgentPatchState::Decoded(agent) => agent.current_floats_are_finite(),
        };
        state_is_finite && self.lists.finite()
    }
}

#[derive(Debug)]
enum FactDelta<'a> {
    Borrowed {
        history: &'a FactHistory,
        from: usize,
    },
    Decoded(Vec<Fact>),
}

impl FactDelta<'_> {
    fn finite(&self) -> bool {
        match self {
            Self::Borrowed { history, from } => history
                .range(*from..history.len())
                .all(|fact| fact.confidence.is_finite()),
            Self::Decoded(facts) => facts.iter().all(|fact| fact.confidence.is_finite()),
        }
    }

    fn apply(self, history: &mut FactHistory) {
        match self {
            Self::Borrowed {
                history: original,
                from,
            } => {
                history.extend(original.range(from..original.len()).map(Fact::into_owned));
            },
            Self::Decoded(facts) => history.extend(facts),
        }
    }
}

impl Serialize for FactDelta<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Borrowed { history, from } => {
                serializer.collect_seq(history.range(*from..history.len()))
            },
            Self::Decoded(facts) => facts.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for FactDelta<'_> {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        Vec::deserialize(input).map(Self::Decoded)
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct AgentUpdate<'a> {
    // The older frame format requires a full top-level state. Patch frames
    // omit it so an older reader cannot mistake them for full replacements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state: Option<Box<Agent>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    patch: Option<AgentPatch<'a>>,
    invalidations: Vec<FactInvalidation>,
    prior_facts: usize,
    new_facts: FactDelta<'a>,
}

impl<'a> AgentUpdate<'a> {
    fn capture(
        agent: &'a Agent,
        len: usize,
        prior_live: &[FactInvalidation],
        baseline: Option<&AgentLists>,
    ) -> Result<Self, &'static str> {
        if len > agent.facts.len() {
            return Err("fact history shrank");
        }
        let mut invalidations = Vec::new();
        for &(offset, invalid_at) in prior_live {
            let after = agent.facts.invalid_at(offset);
            if invalid_at != after {
                invalidations.push((offset, after));
            }
        }
        let (state, patch) = baseline.map_or_else(
            || (Some(Box::new(agent.observer_copy())), None),
            |baseline| {
                (
                    None,
                    Some(AgentPatch {
                        state: AgentPatchState::Borrowed(agent),
                        lists: ListPatch::between(baseline, agent),
                    }),
                )
            },
        );
        Ok(Self {
            state,
            patch,
            invalidations,
            prior_facts: len,
            new_facts: FactDelta::Borrowed {
                history: &agent.facts,
                from: len,
            },
        })
    }

    fn matches(&self, old: Option<&Agent>) -> bool {
        let name = match (&self.state, &self.patch) {
            (Some(state), None) if state.facts.is_empty() => &state.name,
            (None, Some(patch)) if old.is_some_and(|agent| patch.matches(agent)) => {
                &patch.state.agent().name
            },
            _ => return false,
        };
        old.is_none_or(|agent| &agent.name == name)
            && old.map_or(0, |agent| agent.facts.len()) == self.prior_facts
            && self
                .invalidations
                .iter()
                .all(|(i, _)| *i < self.prior_facts)
    }

    fn finite(&self) -> bool {
        self.state
            .as_ref()
            .is_none_or(|state| state.current_floats_are_finite())
            && self.patch.as_ref().is_none_or(AgentPatch::finite)
            && self.new_facts.finite()
    }

    fn apply(self, index: usize, agents: &mut Vec<Agent>) {
        let mut old = agents.get_mut(index);
        let mut agent = if let Some(patch) = self.patch {
            let AgentPatch { state, lists } = patch;
            let mut state = match state {
                AgentPatchState::Borrowed(agent) => agent.save_copy(),
                AgentPatchState::Decoded(agent) => *agent,
            };
            lists.apply(
                old.as_mut().expect("verified agent patch predecessor"),
                &mut state,
            );
            state
        } else {
            *self.state.expect("verified full agent state")
        };
        if let Some(old) = old {
            agent.facts = std::mem::take(&mut old.facts);
            for (offset, invalid_at) in self.invalidations {
                agent.facts.set_invalid_at(offset, invalid_at);
            }
            self.new_facts.apply(&mut agent.facts);
            *old = agent;
        } else {
            self.new_facts.apply(&mut agent.facts);
            agents.push(agent);
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct PlotUpdate<'a> {
    from: usize,
    plots: Cow<'a, [Building]>,
}

#[derive(Debug, Serialize, Deserialize)]
struct TownUpdate<'a> {
    rain_sum: u32,
    rain_days: u8,
    census: Option<CensusUpdate<'a>>,
}

#[derive(Debug)]
enum EventDelta<'a> {
    Borrowed {
        history: &'a EventHistory,
        from: usize,
    },
    Owned(Vec<Event>),
}

impl EventDelta<'_> {
    fn apply(self, events: &mut EventHistory) {
        match self {
            Self::Borrowed { history, from } => {
                events.extend(history.range(from..history.len()).map(Event::into_owned));
            },
            Self::Owned(values) => events.extend(values),
        }
    }
}

impl Serialize for EventDelta<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Borrowed { history, from } => {
                serializer.collect_seq(history.range(*from..history.len()))
            },
            Self::Owned(events) => events.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for EventDelta<'_> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::deserialize(deserializer).map(Self::Owned)
    }
}

/// One saved turn's state, restricted to the new history records.
#[derive(Debug, Serialize, Deserialize)]
pub struct TurnDelta<'a> {
    seed: u64,
    turn: u64,
    day: u64,
    prior_events: usize,
    agents: Vec<AgentUpdate<'a>>,
    places: Cow<'a, [(Place, PlaceState)]>,
    buildings: [PlotUpdate<'a>; Place::ALL.len()],
    town: TownUpdate<'a>,
    events: EventDelta<'a>,
    weather: f32,
    weather_kind: WeatherKind,
    temperature_c: i32,
    village_morale: f32,
    morale_bias: f32,
    rng: Rng,
    halted: Option<Cow<'a, str>>,
}

impl<'a> TurnDelta<'a> {
    /// Build the exact changes from the just-completed turn, including civic
    /// changes made by the normal caller before it commits the step.
    ///
    /// # Errors
    ///
    /// Rejects a turn that does not follow the anchor or rewrites a history.
    pub fn between(anchor: &SaveAnchor, world: &'a World) -> Result<Self, &'static str> {
        Self::with_baseline(anchor, world, None)
    }

    /// Build a turn update using edits to the agent lists in a durable baseline.
    ///
    /// # Errors
    ///
    /// Rejects a turn that does not follow the anchor or rewrites a history.
    pub fn with_baseline(
        anchor: &SaveAnchor,
        world: &'a World,
        baseline: Option<&TurnSaveBaseline>,
    ) -> Result<Self, &'static str> {
        let World {
            seed,
            turn,
            day,
            agents,
            places,
            buildings: world_buildings,
            town,
            events,
            weather,
            weather_kind,
            temperature_c,
            village_morale,
            morale_bias,
            rng,
            halted,
        } = world;
        if anchor.turn.checked_add(1) != Some(*turn) || agents.len() < anchor.agents.len() {
            return Err("turn does not follow its save anchor");
        }
        if baseline.is_some_and(|baseline| {
            baseline.seed != *seed
                || baseline.turn != anchor.turn
                || baseline.agents.len() != anchor.agents.len()
        }) {
            return Err("turn does not follow its agent baseline");
        }
        if anchor.events > events.len() {
            return Err("event history shrank");
        }
        let mut updates = Vec::with_capacity(agents.len());
        for (index, agent) in agents.iter().enumerate() {
            let (prior_facts, prior_live) = anchor.agents.get(index).map_or((0, &[][..]), |old| {
                (old.len, &anchor.live_facts[old.live.clone()])
            });
            updates.push(AgentUpdate::capture(
                agent,
                prior_facts,
                prior_live,
                baseline
                    .and_then(|baseline| baseline.agents.get(index))
                    .and_then(Option::as_ref),
            )?);
        }

        let mut buildings = anchor.district_starts.map(|from| PlotUpdate {
            from,
            plots: Cow::Borrowed(&[]),
        });
        for (place, update) in Place::ALL.into_iter().zip(&mut buildings) {
            update.plots = Cow::Borrowed(
                world_buildings
                    .at(place)
                    .get(update.from..)
                    .ok_or("district history shrank")?,
            );
        }

        let census = if town.census_year() == anchor.census_year {
            None
        } else {
            let census = anchor
                .census
                .as_ref()
                .ok_or("census changed outside its settlement turn")?;
            Some(CensusUpdate::capture(census, town)?)
        };

        Ok(Self {
            seed: *seed,
            turn: *turn,
            day: *day,
            prior_events: anchor.events,
            agents: updates,
            places: Cow::Borrowed(places),
            buildings,
            town: TownUpdate {
                rain_sum: town.rain_sum,
                rain_days: town.rain_days,
                census,
            },
            events: EventDelta::Borrowed {
                history: events,
                from: anchor.events,
            },
            weather: *weather,
            weather_kind: *weather_kind,
            temperature_c: *temperature_c,
            village_morale: *village_morale,
            morale_bias: *morale_bias,
            rng: rng.clone(),
            halted: halted.as_deref().map(Cow::Borrowed),
        })
    }

    /// Read only newly written floats; historical input was already validated.
    #[must_use]
    pub fn finite(&self) -> bool {
        [self.weather, self.village_morale, self.morale_bias]
            .into_iter()
            .all(f32::is_finite)
            && self.places.iter().all(|(_, p)| p.fertility.is_finite())
            && self.agents.iter().all(AgentUpdate::finite)
    }

    /// Replace mutable state and append the histories for the next turn.
    ///
    /// # Errors
    ///
    /// Rejects the wrong predecessor, with the supplied world left intact.
    pub fn apply(self, world: &mut World) -> Result<(), &'static str> {
        if self.seed != world.seed
            || world.turn.checked_add(1) != Some(self.turn)
            || self.prior_events != world.events.len()
            || self.agents.len() < world.agents.len()
        {
            return Err("turn update does not match the preceding world");
        }
        for (index, update) in self.agents.iter().enumerate() {
            if !update.matches(world.agents.get(index)) {
                return Err("turn update does not match the preceding agent state");
            }
        }
        if Place::ALL
            .into_iter()
            .zip(&self.buildings)
            .any(|(place, delta)| delta.from != world.buildings.completed_at(place))
        {
            return Err("turn update does not match the preceding district history");
        }

        if self
            .town
            .census
            .as_ref()
            .is_some_and(|update| !update.matches(&world.town))
        {
            return Err("turn update does not match the preceding census");
        }

        for (index, update) in self.agents.into_iter().enumerate() {
            update.apply(index, &mut world.agents);
        }
        for (place, delta) in Place::ALL.into_iter().zip(self.buildings) {
            let plots = world.buildings.at_mut(place);
            plots.truncate(delta.from);
            plots.extend(delta.plots.into_owned());
        }
        if let Some(census) = self.town.census {
            census.apply(&mut world.town);
        }
        world.town.rain_sum = self.town.rain_sum;
        world.town.rain_days = self.town.rain_days;
        self.events.apply(&mut world.events);
        world.turn = self.turn;
        world.day = self.day;
        world.places = self.places.into_owned();
        world.weather = self.weather;
        world.weather_kind = self.weather_kind;
        world.temperature_c = self.temperature_c;
        world.village_morale = self.village_morale;
        world.morale_bias = self.morale_bias;
        world.rng = self.rng;
        world.halted = self.halted.map(Cow::into_owned);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Belief, BuildingKind, Memory, MemoryKind};

    #[test]
    fn borrowed_fact_tails_keep_invalidations_and_exact_serialized_rows() {
        let mut before = World::founding(7);
        before.agents[0].record_fact("store", "open", 0, 0.9);
        let anchor = SaveAnchor::capture(&before);
        let baseline = TurnSaveBaseline::capture(&before);
        let mut after = before.clone();
        after.turn += 1;
        after.agents[0].record_fact("store", "closed", after.turn, -0.0);
        let fact = Fact {
            id: u64::MAX,
            subject: "é".into(),
            text: "observed\nfrom the path".into(),
            valid_at: u64::MAX - 2,
            invalid_at: Some(u64::MAX - 1),
            expired_at: Some(u64::MAX),
            confidence: f32::from_bits(1),
        };
        after.agents[0].facts.push(fact.clone());

        let captured = TurnDelta::with_baseline(&anchor, &after, Some(&baseline)).unwrap();
        let agent = &captured.agents[0];
        assert_eq!(
            agent.invalidations,
            vec![(before.agents[0].facts.len() - 1, Some(1))]
        );
        assert!(matches!(
            agent.new_facts,
            FactDelta::Borrowed { from, .. } if from == before.agents[0].facts.len()
        ));
        let bytes = serde_json::to_vec(&captured).unwrap();
        let decoded: TurnDelta<'static> = serde_json::from_slice(&bytes).unwrap();
        assert!(
            matches!(&decoded.agents[0].new_facts, FactDelta::Decoded(rows) if rows.len() == 2)
        );
        for delta in [captured, decoded] {
            assert!(delta.finite());
            let mut loaded = before.clone();
            delta.apply(&mut loaded).unwrap();
            assert_eq!(
                serde_json::to_vec(&loaded).unwrap(),
                serde_json::to_vec(&after).unwrap()
            );
        }

        after.agents[0].facts.push(Fact {
            confidence: f32::NAN,
            ..fact
        });
        assert!(!TurnDelta::with_baseline(&anchor, &after, Some(&baseline))
            .unwrap()
            .finite());
    }

    #[test]
    fn adjacent_fact_ranges_and_borrowed_turn_fields_replay_exactly() {
        let mut before = World::founding(7);
        before.turn = 6;
        let first = before.agents[0].facts.len();
        before.agents[0].record_fact("first", "open", 6, 0.9);
        before.agents[0].record_fact("second", "open", 6, 0.9);
        before.agents[0]
            .facts
            .set_invalid_at(first + 1, Some(u64::MAX));
        let second = before.agents[1].facts.len();
        before.agents[1].facts.push(Fact {
            id: second as u64 + 1,
            subject: "third".into(),
            text: "closed".into(),
            valid_at: 4,
            invalid_at: Some(18),
            expired_at: None,
            confidence: 0.9,
        });
        assert!(before.agents[0].cached_live_fact_offsets(6).is_some());
        assert!(before.agents[1].cached_live_fact_offsets(6).is_none());
        let completed = Building {
            district: Place::Shrine,
            plot: 0,
            kind: BuildingKind::Infirmary,
            started_turn: 0,
            work_done: 1,
            completed_turn: Some(6),
        };
        before
            .buildings
            .at_mut(Place::Shrine)
            .push(completed.clone());
        let anchor = SaveAnchor::capture(&before);
        let baseline = TurnSaveBaseline::capture(&before);
        let mut after = before.clone();
        after.turn += 1;
        after.agents[0].facts.set_invalid_at(first, Some(7));
        after.agents[1].facts.set_invalid_at(second, None);
        after.places[0].1.owner = Some("Owner é".into());
        after.halted = Some("paused\nfor weather".into());
        after.buildings.at_mut(Place::Shrine).push(Building {
            plot: 1,
            completed_turn: None,
            ..completed
        });
        let borrowed = TurnDelta::with_baseline(&anchor, &after, Some(&baseline)).unwrap();
        assert_eq!(borrowed.agents[0].invalidations, [(first, Some(7))]);
        assert_eq!(borrowed.agents[1].invalidations, [(second, None)]);
        assert!(
            matches!(&borrowed.places, Cow::Borrowed(places) if std::ptr::eq(*places, after.places.as_slice()))
        );
        assert_eq!(borrowed.halted, Some(Cow::Borrowed("paused\nfor weather")));
        let bytes = serde_json::to_vec(&borrowed).unwrap();
        let decoded: TurnDelta<'static> = serde_json::from_slice(&bytes).unwrap();
        assert!(matches!(decoded.places, Cow::Owned(_)));
        assert_eq!(
            serde_json::to_vec(&decoded.places).unwrap(),
            serde_json::to_vec(&borrowed.places).unwrap()
        );
        assert_eq!(decoded.halted, borrowed.halted);
        let expected = serde_json::to_vec(&after).unwrap();
        for update in [borrowed, decoded] {
            let mut replayed = before.clone();
            update.apply(&mut replayed).unwrap();
            assert_eq!(serde_json::to_vec(&replayed).unwrap(), expected);
        }

        after.buildings.at_mut(Place::Shrine).clear();
        assert_eq!(
            TurnDelta::between(&anchor, &after).unwrap_err(),
            "district history shrank"
        );
    }

    #[test]
    fn borrowed_event_tails_match_owned_frames_and_both_replay_paths() {
        let event: Event = Event {
            turn: 0,
            actor: "Ada".into(),
            place: Place::Hut,
            kind: crate::EventKind::Speech,
            action: "speak".into(),
            text: "Ada speaks".into(),
            spoken: true,
            social: Some("greet".into()),
            intensity: Some(-0.0),
            grounded: None,
            divine: false,
        };
        let mut before = World::founding(7);
        while before.events.len() < crate::history::BLOCK - 1 {
            before.events.push(event.clone());
        }
        let anchor = SaveAnchor::capture(&before);
        let mut after = before.clone();
        after.turn += 1;
        after.events.push(event.clone());
        after.events.push(Event {
            turn: u64::MAX,
            grounded: Some(f32::from_bits(1)),
            ..event
        });

        let borrowed = TurnDelta::between(&anchor, &after).unwrap();
        assert!(
            matches!(borrowed.events, EventDelta::Borrowed { from, .. } if from == before.events.len())
        );
        let bytes = serde_json::to_vec(&borrowed).unwrap();
        let decoded: TurnDelta<'static> = serde_json::from_slice(&bytes).unwrap();
        assert!(matches!(&decoded.events, EventDelta::Owned(events) if events.len() == 2));
        assert_eq!(serde_json::to_vec(&decoded).unwrap(), bytes);

        let expected = serde_json::to_vec(&after.events).unwrap();
        for update in [borrowed, decoded] {
            let mut replayed = before.clone();
            update.apply(&mut replayed).unwrap();
            assert_eq!(serde_json::to_vec(&replayed.events).unwrap(), expected);
        }
        after.events = EventHistory::default();
        assert_eq!(
            TurnDelta::between(&anchor, &after).unwrap_err(),
            "event history shrank"
        );
    }

    #[test]
    fn agent_patches_keep_signed_zeros_edits_and_newborn_lists() {
        let mut previous = World::founding(7);
        let parent = &mut previous.agents[0];
        parent.memories = (0..4)
            .map(|turn| Memory::new(turn, "village memory", 0.0, MemoryKind::Own))
            .collect();
        parent.beliefs = vec![
            Belief::observed("a store", 1, 0),
            Belief::observed("a hut", 2, 0),
        ];
        parent.line_ledger = vec![(1, "one".into()), (2, "two".into()), (3, "three".into())];
        let anchor = SaveAnchor::capture(&previous);
        let mut baseline = TurnSaveBaseline::capture(&previous);
        let mut after = previous.clone();
        after.turn += 1;
        let agent = &mut after.agents[0];
        agent.memories[1].salience = -0.0;
        agent.memories[2].tags.push("new".into());
        agent.beliefs.remove(0);
        agent.relations[0].affinity = -0.0;
        agent.trust[0].1 = -0.0;
        agent.line_ledger.pop();
        let mut child = after.agents[0].observer_copy();
        child.name = "Child".into();
        after.agents.push(child);

        let delta = TurnDelta::with_baseline(&anchor, &after, Some(&baseline)).unwrap();
        let patch = delta.agents[0].patch.as_ref().unwrap();
        assert!(matches!(patch.state, AgentPatchState::Borrowed(_)));
        let encoded = serde_json::to_vec(&delta).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
        assert!(json["agents"][0].get("state").is_none());
        assert!(json["agents"][0]["patch"]["state"].is_array());
        assert_eq!(
            json["agents"][after.agents.len() - 1]["state"]["memories"]
                .as_array()
                .unwrap()
                .len(),
            4
        );

        let mut malformed = json.clone();
        malformed["agents"][0]["patch"]["lists"]["memories"]["remove"] = u64::MAX.into();
        let original = serde_json::to_vec(&previous).unwrap();
        assert!(serde_json::from_value::<TurnDelta<'static>>(malformed)
            .unwrap()
            .apply(&mut previous)
            .is_err());
        assert_eq!(serde_json::to_vec(&previous).unwrap(), original);

        let mut malformed = json.clone();
        malformed["agents"][0]["patch"]["state"][8] = serde_json::json!([["extra", 1.0]]);
        assert!(serde_json::from_value::<TurnDelta<'static>>(malformed)
            .unwrap()
            .apply(&mut previous)
            .is_err());
        assert_eq!(serde_json::to_vec(&previous).unwrap(), original);

        let mut legacy = json;
        for update in legacy["agents"].as_array_mut().unwrap() {
            if let Some(state) = update.get_mut("patch").and_then(|v| v.get_mut("state")) {
                let agent: Agent = serde_json::from_value(state.take()).unwrap();
                *state = serde_json::to_value(agent).unwrap();
            }
        }
        let mut from_legacy = previous.clone();
        serde_json::from_value::<TurnDelta<'static>>(legacy)
            .unwrap()
            .apply(&mut from_legacy)
            .unwrap();
        assert_eq!(
            serde_json::to_vec(&from_legacy).unwrap(),
            serde_json::to_vec(&after).unwrap()
        );

        let mut direct = previous.clone();
        TurnDelta::with_baseline(&anchor, &after, Some(&baseline))
            .unwrap()
            .apply(&mut direct)
            .unwrap();
        assert_eq!(
            serde_json::to_vec(&direct).unwrap(),
            serde_json::to_vec(&after).unwrap()
        );

        serde_json::from_slice::<TurnDelta<'static>>(&encoded)
            .unwrap()
            .apply(&mut previous)
            .unwrap();
        assert_eq!(
            serde_json::to_vec(&previous).unwrap(),
            serde_json::to_vec(&after).unwrap()
        );
        baseline.advance(&delta);
        let anchor = SaveAnchor::capture(&after);
        after.turn += 1;
        let unchanged = TurnDelta::with_baseline(&anchor, &after, Some(&baseline)).unwrap();
        let json = serde_json::to_value(unchanged).unwrap();
        assert!(json["agents"]
            .as_array()
            .unwrap()
            .iter()
            .all(|agent| agent["patch"]["lists"].as_object().unwrap().is_empty()));
    }

    #[test]
    fn positional_agent_state_matches_the_named_projection() {
        let mut world = World::founding(7);
        let anchor = SaveAnchor::capture(&world);
        let baseline = TurnSaveBaseline::capture(&world);
        world.turn += 1;
        let agent = &mut world.agents[0];
        agent.food = 1;
        agent.hunger = 2;
        agent.starving_turns = 3;
        agent.standing = -0.0;
        agent.born_turn = 10;
        agent.generation = 11;
        agent.parents = vec!["first parent".into(), "second parent".into()];
        agent.water = 12;
        agent.wood = 13;
        agent.herbs = 14;
        agent.tools = 15;
        agent.coin = 16;
        agent.thirst = 17;
        agent.energy = 18;
        agent.warmth = 19;
        agent.health = 20;
        agent.stress = 20.125;
        agent.hope = 21.25;
        agent.devotion = 22.5;
        agent.current_goal = "current".into();
        agent.explicit_goal = Some("explicit".into());
        agent.motive = Some("intent".into());
        agent.opinion = 0.25;
        agent.partner = Some("partner".into());
        agent.reflection_poignancy = 23.75;
        agent.evicted_memories = 24;
        agent.record_fact("subject", "archived value", 1, 0.5);
        let expected = serde_json::to_value(agent.save_copy()).unwrap();
        let delta = TurnDelta::with_baseline(&anchor, &world, Some(&baseline)).unwrap();
        let encoded = serde_json::to_value(delta).unwrap();
        let row = &encoded["agents"][0]["patch"]["state"];
        assert_eq!(
            row.as_array().unwrap().len(),
            expected.as_object().unwrap().len()
        );
        let decoded: Agent = serde_json::from_value(row.clone()).unwrap();
        assert_eq!(decoded.standing.to_bits(), (-0.0_f32).to_bits());
        assert_eq!(serde_json::to_value(decoded).unwrap(), expected);
    }

    #[test]
    fn patch_checks_nonfinite_values_in_changed_lists() {
        let mut world = World::founding(7);
        let anchor = SaveAnchor::capture(&world);
        let baseline = TurnSaveBaseline::capture(&world);
        world.turn += 1;
        world.agents[0].trust[0].1 = f32::NAN;
        let delta = TurnDelta::with_baseline(&anchor, &world, Some(&baseline)).unwrap();
        assert!(!delta.finite());
    }

    #[test]
    fn baseline_requires_a_valid_replacement_for_inherited_nonfinite_values() {
        let mut world = World::founding(7);
        world.agents[0].trust[0].1 = f32::INFINITY;
        let anchor = SaveAnchor::capture(&world);
        let mut baseline = TurnSaveBaseline::capture(&world);
        world.turn += 1;
        let invalid = TurnDelta::with_baseline(&anchor, &world, Some(&baseline)).unwrap();
        assert!(!invalid.finite());
        assert!(invalid.agents[0].state.is_some());

        world.agents[0].trust[0].1 = 2.0;
        let repaired = TurnDelta::with_baseline(&anchor, &world, Some(&baseline)).unwrap();
        assert!(repaired.finite());
        assert!(repaired.agents[0].state.is_some());
        baseline.advance(&repaired);
        let anchor = SaveAnchor::capture(&world);
        world.turn += 1;
        let next = TurnDelta::with_baseline(&anchor, &world, Some(&baseline)).unwrap();
        assert!(next.agents[0].patch.is_some());
    }
}
