//! Exact state changes across a committed turn. Recovery applies stored data
//! directly, independent of the version of the rules that produced it.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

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

#[derive(Debug, Serialize, Deserialize)]
struct AgentUpdate {
    state: Agent,
    invalidations: Vec<(usize, Option<u64>)>,
    prior_facts: usize,
    new_facts: Vec<Fact>,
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
    agents: Vec<AgentUpdate>,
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
        let new_events = capture_events(events, anchor.events)?;
        let agents = agents
            .iter()
            .enumerate()
            .map(|(index, agent)| {
                let from = anchor.agents.get(index);
                let len = from.map_or(0, |old| old.len);
                if len > agent.facts.len() {
                    return Err("fact history shrank");
                }
                let facts = agent
                    .facts
                    .range(len..agent.facts.len())
                    .map(Fact::into_owned)
                    .collect();
                let mut invalidations = Vec::new();
                if let Some(from) = from {
                    for &(offset, invalid_at) in &from.live {
                        let after = agent.facts.invalid_at(offset);
                        if invalid_at != after {
                            invalidations.push((offset, after));
                        }
                    }
                }
                Ok(AgentUpdate {
                    state: agent.observer_copy(),
                    invalidations,
                    prior_facts: len,
                    new_facts: facts,
                })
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
            && self.agents.iter().all(|a| {
                a.state.current_floats_are_finite()
                    && a.new_facts.iter().all(|f| f.confidence.is_finite())
            })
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
            let old = world.agents.get(index);
            if old.is_some_and(|agent| agent.name != update.state.name)
                || old.map_or(0, |agent| agent.facts.len()) != update.prior_facts
                || !update.state.facts.is_empty()
                || update
                    .invalidations
                    .iter()
                    .any(|(i, _)| *i >= update.prior_facts)
            {
                return Err("turn update does not match the preceding fact history");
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
            let mut agent = update.state;
            if let Some(old) = world.agents.get_mut(index) {
                agent.facts = std::mem::take(&mut old.facts);
                for (offset, invalid_at) in update.invalidations {
                    agent.facts.set_invalid_at(offset, invalid_at);
                }
                agent.facts.extend(update.new_facts);
                *old = agent;
            } else {
                agent.facts.extend(update.new_facts);
                world.agents.push(agent);
            }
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
