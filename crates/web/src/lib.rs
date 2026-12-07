//! Browser bindings for the same observer that drives the desktop village.

use serde::Serialize;
use society_sim::observer::{self, VillageIntervention};
use society_sim::{Building, BuildingKind, Place, PlaceState, TurnRecord, World};
use wasm_bindgen::prelude::*;

const INTERVENTIONS: [VillageIntervention; 5] = [
    VillageIntervention::RingBell,
    VillageIntervention::HarvestFeast,
    VillageIntervention::MerchantCaravan,
    VillageIntervention::ShrineBlessing,
    VillageIntervention::HerbalRemedy,
];

/// The Web Worker owns this world and its latest turn record.
#[derive(Debug)]
#[wasm_bindgen]
pub struct Game {
    world: World,
    latest: Option<TurnRecord>,
}

#[wasm_bindgen]
impl Game {
    #[must_use]
    #[wasm_bindgen(constructor)]
    pub fn new(seed: u64) -> Self {
        Self {
            world: World::founding(seed),
            latest: None,
        }
    }

    /// Resume an `IndexedDB` checkpoint.
    ///
    /// # Errors
    /// Returns a message if the data cannot be decoded as a world.
    pub fn restore(save: &str) -> Result<Self, String> {
        let mut world: World = serde_json::from_str(save).map_err(|error| error.to_string())?;
        world.warm_caches();
        Ok(Self {
            world,
            latest: None,
        })
    }

    /// Advance interactive turns in a bounded batch.
    ///
    /// # Errors
    /// Returns the engine halt reason or an invalid batch size.
    pub fn advance(&mut self, turns: u8) -> Result<(), String> {
        if !(1..=20).contains(&turns) {
            return Err("Choose between 1 and 20 turns.".into());
        }
        for _ in 0..turns {
            let (record, _) = observer::step(&mut self.world)?;
            self.latest = Some(record);
        }
        Ok(())
    }

    /// Apply one of the desktop Providence actions.
    ///
    /// # Errors
    /// Returns a message for an unknown intervention.
    pub fn intervene(&mut self, kind: &str) -> Result<String, String> {
        let action = INTERVENTIONS
            .into_iter()
            .find(|action| action.label() == kind)
            .ok_or("Unknown Providence action.")?;
        Ok(action.apply(&mut self.world).into())
    }

    pub fn write_chronicle(&mut self, text: &str) {
        let text = text.trim();
        if !text.is_empty() {
            observer::write_chronicle(&mut self.world, text.to_owned());
        }
    }

    /// Serialize the full world for browser persistence.
    ///
    /// # Errors
    /// Returns a message if serialization fails.
    pub fn checkpoint(&self) -> Result<String, String> {
        json(&self.world)
    }

    /// Serialize a bounded view for the browser.
    ///
    /// # Errors
    /// Returns a message if serialization fails.
    pub fn snapshot(&self) -> Result<String, String> {
        let world = &self.world;
        let places = world.places.iter().map(|(place, stock)| Landmark {
            id: *place,
            title: place.title(),
            stock,
            kind: BuildingKind::for_district(*place).label(),
            buildings: world.buildings.at(*place),
        });
        let villagers = world.living().map(|villager| Villager {
            name: &villager.name,
            role: villager.role.id(),
            place: villager.place,
            health: villager.health,
        });
        json(&serde_json::json!({
            "seed": world.seed.to_string(),
            "turn": world.turn,
            "day": world.day,
            "season": world.season().id(),
            "time": world.time_of_day().id(),
            "weather": world.weather_kind.id(),
            "temperature": world.temperature_c,
            "halted": world.halted,
            "population": world.population(),
            "buildings": world.completed_buildings(),
            "places": places.collect::<Vec<_>>(),
            "villagers": villagers.collect::<Vec<_>>(),
            "wardCount": world.town.wards().len(),
            "census": world.town.totals(),
            "events": world.events.iter().rev().take(60).collect::<Vec<_>>(),
        }))
    }

    /// Inspect recent evidence for an individual villager.
    ///
    /// # Errors
    /// Returns a message if the villager no longer exists or serialization fails.
    pub fn inspect(&self, name: &str) -> Result<String, String> {
        let villager = self.world.agent(name).ok_or("Villager not found.")?;
        let decision = self
            .latest
            .as_ref()
            .and_then(|record| record.agents.iter().find(|agent| agent.name == name));
        json(&serde_json::json!({
            "name": villager.name,
            "persona": villager.persona,
            "place": villager.place.title(),
            "role": villager.role.id(),
            "goal": villager.current_goal,
            "health": villager.health,
            "hunger": villager.hunger,
            "thirst": villager.thirst,
            "mood": villager.mood.id(),
            "memories": villager.memories.iter().rev().take(8).collect::<Vec<_>>(),
            "decision": decision,
        }))
    }

    /// Read a page of settlement wards.
    ///
    /// # Errors
    /// Returns a message if serialization fails.
    pub fn wards(&self, offset: usize) -> Result<String, String> {
        let wards = self.world.town.wards();
        let offset = offset.min(wards.len());
        let end = offset.saturating_add(12).min(wards.len());
        json(&serde_json::json!({
            "total": wards.len(),
            "offset": offset,
            "wards": wards[offset..end].iter().map(society_sim::Ward::summary).collect::<Vec<_>>(),
        }))
    }
}

#[derive(Serialize)]
struct Landmark<'a> {
    id: Place,
    title: &'static str,
    stock: &'a PlaceState,
    kind: &'static str,
    buildings: &'a [Building],
}

#[derive(Serialize)]
struct Villager<'a> {
    name: &'a str,
    role: &'static str,
    place: Place,
    health: u8,
}

fn json(value: &impl Serialize) -> Result<String, String> {
    serde_json::to_string(value).map_err(|error| error.to_string())
}
