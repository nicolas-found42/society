//! Exact state changes across a committed turn. Recovery applies stored data
//! directly, independent of the version of the rules that produced it.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use crate::agent_lists::{AgentLists, ListPatch};
use crate::town::delta::{CensusAnchor, CensusUpdate};
use crate::{
    Agent, Building, Event, EventHistory, Fact, Place, PlaceState, Rng, WeatherKind, World,
};

#[derive(Debug)]
struct FactAnchor {
    len: usize,
    live: Vec<(usize, Option<u64>)>,
}

/// Captured immediately before advancing one turn under the world lock.
#[derive(Debug)]
pub struct SaveAnchor {
    turn: u64,
    events: usize,
    agents: Vec<FactAnchor>,
    district_starts: [usize; Place::ALL.len()],
    census_year: u64,
    census: Option<CensusAnchor>,
}

impl SaveAnchor {
    #[must_use]
    pub fn capture(world: &World) -> Self {
        Self {
            turn: world.turn,
            events: world.events.len(),
            agents: world
                .agents
                .iter()
                .map(|a| FactAnchor {
                    len: a.facts.len(),
                    live: a
                        .live_fact_offsets(world.turn)
                        .into_iter()
                        .map(|index| (index, a.facts.invalid_at(index)))
                        .collect(),
                })
                .collect(),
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
    state: Agent,
    lists: ListPatch<'a>,
}

#[derive(Debug, Serialize, Deserialize)]
struct AgentUpdate<'a> {
    // The older frame format requires a full top-level state. Patch frames
    // omit it so an older reader cannot mistake them for full replacements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state: Option<Box<Agent>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    patch: Option<Box<AgentPatch<'a>>>,
    invalidations: Vec<(usize, Option<u64>)>,
    prior_facts: usize,
    new_facts: Vec<Fact>,
}

impl<'a> AgentUpdate<'a> {
    fn capture(
        agent: &'a Agent,
        from: Option<&FactAnchor>,
        baseline: Option<&AgentLists>,
    ) -> Result<Self, &'static str> {
        let len = from.map_or(0, |old| old.len);
        if len > agent.facts.len() {
            return Err("fact history shrank");
        }
        let mut invalidations = Vec::new();
        if let Some(from) = from {
            for &(offset, invalid_at) in &from.live {
                let after = agent.facts.invalid_at(offset);
                if invalid_at != after {
                    invalidations.push((offset, after));
                }
            }
        }
        let (state, patch) = baseline.map_or_else(
            || (Some(Box::new(agent.observer_copy())), None),
            |baseline| {
                (
                    None,
                    Some(Box::new(AgentPatch {
                        state: agent.save_copy(),
                        lists: ListPatch::between(baseline, agent),
                    })),
                )
            },
        );
        Ok(Self {
            state,
            patch,
            invalidations,
            prior_facts: len,
            new_facts: agent
                .facts
                .range(len..agent.facts.len())
                .map(Fact::into_owned)
                .collect(),
        })
    }

    fn matches(&self, old: Option<&Agent>) -> bool {
        let state = match (&self.state, &self.patch) {
            (Some(state), None) => state,
            (None, Some(patch))
                if old.is_some_and(|agent| patch.lists.matches(agent, &patch.state)) =>
            {
                &patch.state
            },
            _ => return false,
        };
        old.is_none_or(|agent| agent.name == state.name)
            && old.map_or(0, |agent| agent.facts.len()) == self.prior_facts
            && state.facts.is_empty()
            && self
                .invalidations
                .iter()
                .all(|(i, _)| *i < self.prior_facts)
    }

    fn finite(&self) -> bool {
        self.state
            .as_ref()
            .is_none_or(|state| state.current_floats_are_finite())
            && self
                .patch
                .as_ref()
                .is_none_or(|patch| patch.state.current_floats_are_finite() && patch.lists.finite())
            && self.new_facts.iter().all(|f| f.confidence.is_finite())
    }

    fn apply(self, index: usize, agents: &mut Vec<Agent>) {
        let mut old = agents.get_mut(index);
        let mut agent = if let Some(patch) = self.patch {
            let AgentPatch { mut state, lists } = *patch;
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
            agent.facts.extend(self.new_facts);
            *old = agent;
        } else {
            agent.facts.extend(self.new_facts);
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

/// One saved turn's state, restricted to the new history records.
#[derive(Debug, Serialize, Deserialize)]
pub struct TurnDelta<'a> {
    seed: u64,
    turn: u64,
    day: u64,
    prior_events: usize,
    agents: Vec<AgentUpdate<'a>>,
    places: Vec<(Place, PlaceState)>,
    buildings: [PlotUpdate<'a>; Place::ALL.len()],
    town: TownUpdate<'a>,
    events: Vec<Event>,
    weather: f32,
    weather_kind: WeatherKind,
    temperature_c: i32,
    village_morale: f32,
    morale_bias: f32,
    rng: Rng,
    halted: Option<String>,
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
            buildings,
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
        let new_events = capture_events(events, anchor.events)?;
        let agents = agents
            .iter()
            .enumerate()
            .map(|(index, agent)| {
                AgentUpdate::capture(
                    agent,
                    anchor.agents.get(index),
                    baseline
                        .and_then(|baseline| baseline.agents.get(index))
                        .and_then(Option::as_ref),
                )
            })
            .collect::<Result<_, &'static str>>()?;

        let buildings = Place::ALL
            .into_iter()
            .zip(anchor.district_starts)
            .map(|(place, from)| {
                buildings.at(place).get(from..).map(|plots| PlotUpdate {
                    from,
                    plots: Cow::Borrowed(plots),
                })
            })
            .collect::<Option<Vec<_>>>()
            .ok_or("district history shrank")?
            .try_into()
            .map_err(|_plots| "district count changed")?;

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
            agents,
            places: places.clone(),
            buildings,
            town: TownUpdate {
                rain_sum: town.rain_sum,
                rain_days: town.rain_days,
                census,
            },
            events: new_events,
            weather: *weather,
            weather_kind: *weather_kind,
            temperature_c: *temperature_c,
            village_morale: *village_morale,
            morale_bias: *morale_bias,
            rng: rng.clone(),
            halted: halted.clone(),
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
        world.events.extend(self.events);
        world.turn = self.turn;
        world.day = self.day;
        world.places = self.places;
        world.weather = self.weather;
        world.weather_kind = self.weather_kind;
        world.temperature_c = self.temperature_c;
        world.village_morale = self.village_morale;
        world.morale_bias = self.morale_bias;
        world.rng = self.rng;
        world.halted = self.halted;
        Ok(())
    }
}

fn capture_events(events: &EventHistory, from: usize) -> Result<Vec<Event>, &'static str> {
    if from > events.len() {
        return Err("event history shrank");
    }
    Ok(events
        .range(from..events.len())
        .map(Event::into_owned)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Belief, Memory, MemoryKind};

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
        let encoded = serde_json::to_vec(&delta).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
        assert!(json["agents"][0].get("state").is_none());
        assert_eq!(
            json["agents"][after.agents.len() - 1]["state"]["memories"]
                .as_array()
                .unwrap()
                .len(),
            4
        );

        let mut malformed = json;
        malformed["agents"][0]["patch"]["lists"]["memories"]["remove"] = u64::MAX.into();
        let original = serde_json::to_vec(&previous).unwrap();
        assert!(serde_json::from_value::<TurnDelta<'static>>(malformed)
            .unwrap()
            .apply(&mut previous)
            .is_err());
        assert_eq!(serde_json::to_vec(&previous).unwrap(), original);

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
