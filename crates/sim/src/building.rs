//! Construction extends each landmark into a district. Buildings share their
//! district's roads and stores, so the seven original places remain routable.

use serde::{Deserialize, Serialize};

use crate::world::{Agent, Place, World};

const FOUNDING_GRACE_TURNS: u64 = 36;
const PUBLIC_TIMBER_RESERVE: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildingKind {
    Storehouse,
    Farmhouse,
    Workshop,
    Cistern,
    Cottage,
    Infirmary,
    Sawmill,
}

impl BuildingKind {
    #[must_use]
    pub const fn for_district(district: Place) -> Self {
        match district {
            Place::Granary => Self::Storehouse,
            Place::Field => Self::Farmhouse,
            Place::Market => Self::Workshop,
            Place::Well => Self::Cistern,
            Place::Hut => Self::Cottage,
            Place::Shrine => Self::Infirmary,
            Place::Woods => Self::Sawmill,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Storehouse => "Storehouse",
            Self::Farmhouse => "Farmhouse",
            Self::Workshop => "Workshop",
            Self::Cistern => "Cistern",
            Self::Cottage => "Cottage",
            Self::Infirmary => "Infirmary",
            Self::Sawmill => "Sawmill",
        }
    }

    #[must_use]
    pub const fn work_required(self) -> u8 {
        match self {
            Self::Workshop | Self::Cistern | Self::Sawmill => 3,
            _ => 2,
        }
    }

    const fn useful_per_landmark(self) -> u32 {
        match self {
            Self::Storehouse => 6,
            Self::Cistern => 5,
            Self::Farmhouse | Self::Sawmill => 2,
            Self::Workshop | Self::Cottage | Self::Infirmary => 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Building {
    pub district: Place,
    pub plot: usize,
    pub kind: BuildingKind,
    pub started_turn: u64,
    pub work_done: u8,
    pub completed_turn: Option<u64>,
}

impl Building {
    #[must_use]
    pub const fn is_complete(&self) -> bool {
        self.completed_turn.is_some()
    }
}

/// Districts append in plot order. Only the last plot can be unfinished.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Settlement([Vec<Building>; Place::ALL.len()]);

impl Settlement {
    #[must_use]
    pub fn at(&self, district: Place) -> &[Building] {
        &self.0[district.ring_index()]
    }

    pub fn iter(&self) -> impl Iterator<Item = &Building> {
        self.0.iter().flatten()
    }

    pub(crate) const fn at_mut(&mut self, district: Place) -> &mut Vec<Building> {
        &mut self.0[district.ring_index()]
    }

    #[must_use]
    pub fn completed_at(&self, district: Place) -> usize {
        let plots = self.at(district);
        plots.len() - usize::from(plots.last().is_some_and(|b| !b.is_complete()))
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Timber {
    Carried,
    District,
    Communal,
}

impl World {
    #[must_use]
    pub fn completed_buildings(&self) -> usize {
        self.core_completed_buildings() + self.town.completed_buildings()
    }

    #[must_use]
    pub fn core_completed_buildings(&self) -> usize {
        Place::ALL
            .into_iter()
            .map(|district| self.buildings.completed_at(district))
            .sum()
    }

    /// Count the completed plots that contribute to a landmark's mechanics.
    pub(crate) fn district_buildings(&self, district: Place) -> u32 {
        (self.buildings.completed_at(district) as u32)
            .min(BuildingKind::for_district(district).useful_per_landmark())
    }
}

pub(crate) fn ready(w: &World, a: &Agent) -> bool {
    plan(w, a).is_some()
}

const fn fit_for_work(w: &World, a: &Agent) -> bool {
    a.alive
        && w.turn >= FOUNDING_GRACE_TURNS
        && a.energy >= 3
        && (a.hunger == 0 || a.food > 0)
        && (a.thirst < 2 || a.water > 0)
        && a.health >= 6
}

pub(crate) fn next_step(w: &World, a: &Agent) -> Option<Place> {
    // A villager takes their own timber with them and travels with supplies.
    // Communal timber may be spent while they are in transit.
    if a.wood == 0 || a.food == 0 || a.water == 0 || !fit_for_work(w, a) {
        return None;
    }
    let local = w.buildings.completed_at(a.place);
    let local_needs_work = needs_work(w, a.place);
    let target = Place::ALL
        .into_iter()
        .filter(|&p| p != a.place)
        .map(|p| (p, w.buildings.completed_at(p)))
        .filter(|&(p, count)| needs_work(w, p) && (!local_needs_work || count < local))
        .min_by_key(|&(p, count)| (count, a.place.ring_distance(p)))?
        .0;
    a.place
        .adjacent()
        .iter()
        .copied()
        .find(|&p| p.ring_distance(target) < a.place.ring_distance(target))
}

pub(crate) fn plan(w: &World, a: &Agent) -> Option<Timber> {
    if !fit_for_work(w, a) || !needs_work(w, a.place) {
        return None;
    }

    let here = w.place_state(a.place);
    let woods = w.place_state(Place::Woods);
    if a.wood > 0 {
        Some(Timber::Carried)
    } else if a.place != Place::Woods && here.owner.is_none() && here.wood > PUBLIC_TIMBER_RESERVE {
        Some(Timber::District)
    } else if woods.owner.is_none() && woods.wood > PUBLIC_TIMBER_RESERVE {
        // The parish hauls spare timber from the Woods for local works.
        Some(Timber::Communal)
    } else {
        None
    }
}

fn needs_work(w: &World, district: Place) -> bool {
    let plots = w.buildings.at(district);
    if let Some(site) = plots.last().filter(|site| !site.is_complete()) {
        // Builders can work together, but the final work needs a later turn.
        return w.turn > site.started_turn || site.work_done < site.kind.work_required() - 1;
    }
    plots.len() < BuildingKind::for_district(district).useful_per_landmark() as usize
}

pub(crate) fn work(w: &mut World, actor: &str, district: Place, timber: Timber) -> (bool, String) {
    let turn = w.turn;
    let builder = w
        .agent_mut(actor)
        .expect("builder was present when planning");
    builder.energy -= 2;
    match timber {
        Timber::Carried => builder.wood -= 1,
        Timber::District => w.place_state_mut(district).wood -= 1,
        Timber::Communal => w.place_state_mut(Place::Woods).wood -= 1,
    }

    let plots = w.buildings.at_mut(district);
    if plots.last().is_none_or(Building::is_complete) {
        plots.push(Building {
            kind: BuildingKind::for_district(district),
            district,
            plot: plots.len() + 1,
            started_turn: turn,
            work_done: 0,
            completed_turn: None,
        });
    }
    let building = plots.last_mut().expect("a construction site exists");
    building.work_done += 1;
    let required = building.kind.work_required();
    let title = building.kind.label();
    if building.work_done == required {
        building.completed_turn = Some(turn);
        (
            true,
            format!(
                "{actor} completed {title} {} in {}.",
                building.plot,
                district.title()
            ),
        )
    } else {
        (
            false,
            format!(
                "{actor} worked on {title} {} in {} ({}/{}).",
                building.plot,
                district.title(),
                building.work_done,
                required
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_cannot_finish_on_the_start_turn_or_repeat_finished_capacity() {
        let mut world = World::founding(7);
        world.turn = FOUNDING_GRACE_TURNS;
        let district = Place::Market;
        let kind = BuildingKind::for_district(district);
        for name in ["Ada", "Bo"] {
            let builder = world.agent_mut(name).unwrap();
            builder.place = district;
            builder.wood = 3;
            builder.energy = 10;
            builder.hunger = 0;
            builder.thirst = 0;
        }
        let intent = crate::Intent::parse("build", district).unwrap();
        let build = |world: &mut World, name| {
            crate::apply(world, name, &intent, "", crate::SocialAct::None).accepted
        };

        assert!(build(&mut world, "Ada"));
        assert!(build(&mut world, "Bo"));
        let builder = world.agent("Bo").unwrap();
        let supplies = (builder.energy, builder.wood);
        assert!(!build(&mut world, "Bo"));
        let builder = world.agent("Bo").unwrap();
        assert_eq!((builder.energy, builder.wood), supplies);
        assert_eq!(world.buildings.completed_at(district), 0);
        assert_eq!(
            world.buildings.at(district)[0].work_done,
            kind.work_required() - 1
        );

        world.turn += 1;
        assert!(build(&mut world, "Bo"));
        assert_eq!(world.buildings.completed_at(district), 1);
        assert!(!build(&mut world, "Ada"));
        assert_eq!(world.town.wards(), []);

        // A save from before the limit may already have paid for another site.
        world.buildings.at_mut(district).push(Building {
            district,
            plot: 2,
            kind,
            started_turn: FOUNDING_GRACE_TURNS,
            work_done: kind.work_required() - 1,
            completed_turn: None,
        });
        assert!(build(&mut world, "Ada"));
        assert_eq!(world.buildings.completed_at(district), 2);
        assert!(!build(&mut world, "Ada"));
    }

    #[test]
    fn building_spends_timber_only_when_work_is_accepted() {
        let mut world = World::founding(7);
        world.turn = FOUNDING_GRACE_TURNS;
        let woods = world.place_state_mut(Place::Woods);
        woods.wood = PUBLIC_TIMBER_RESERVE + 1;
        let place = world.agent("Ada").unwrap().place;
        let intent = crate::Intent::parse("build", place).unwrap();
        let build =
            |world: &mut World| crate::apply(world, "Ada", &intent, "", crate::SocialAct::None);
        let first = build(&mut world);
        assert!(first.accepted);
        assert_eq!(world.buildings.at(place)[0].work_done, 1);
        assert_eq!(world.completed_buildings(), 0);
        assert_eq!(world.place_state(Place::Woods).wood, PUBLIC_TIMBER_RESERVE);
        let energy = world.agent("Ada").unwrap().energy;
        assert!(!build(&mut world).accepted);
        assert_eq!(world.place_state(Place::Woods).wood, PUBLIC_TIMBER_RESERVE);
        assert_eq!(world.agent("Ada").unwrap().energy, energy);
        assert_eq!(world.buildings.at(place)[0].work_done, 1);

        let ada = world.agent_mut("Ada").unwrap();
        ada.wood = 1;
        ada.hunger = 2;
        ada.food = 0;
        assert!(
            !build(&mut world).accepted,
            "food takes priority over a building"
        );
        assert_eq!(world.agent("Ada").unwrap().wood, 1);
    }

    #[test]
    fn a_supplied_builder_can_seek_space_in_another_district() {
        let mut world = World::founding(7);
        open_first_ward(&mut world);
        let ada = world.agent_mut("Ada").unwrap();
        ada.wood = 2;
        ada.food = 2;
        ada.water = 2;
        ada.hunger = 0;
        ada.thirst = 0;
        ada.energy = 10;
        ada.health = 10;
        let place = ada.place;
        let kind = BuildingKind::for_district(place);
        world.buildings.at_mut(place).clear();
        world.buildings.at_mut(place.adjacent()[0]).clear();
        for plot in 1..=20 {
            world.buildings.at_mut(place).push(Building {
                district: place,
                plot,
                kind,
                started_turn: 30,
                work_done: kind.work_required(),
                completed_turn: Some(31),
            });
        }
        let ada = world.agent("Ada").unwrap();
        assert!(!ready(&world, ada));
        let next = next_step(&world, ada).unwrap();
        assert!(place.adjacent().contains(&next));
        assert!(crate::shortlist(&world, ada).contains(&format!("go:{}", next.id())));
        world.buildings.at_mut(place).push(Building {
            district: place,
            plot: 21,
            kind,
            started_turn: 35,
            work_done: kind.work_required() - 1,
            completed_turn: None,
        });
        let intent = crate::Intent::parse("build", place).unwrap();
        assert!(crate::apply(&mut world, "Ada", &intent, "", crate::SocialAct::None).accepted);
        assert_eq!(world.buildings.completed_at(place), 21);
        assert!(!ready(&world, world.agent("Ada").unwrap()));
    }

    fn open_first_ward(world: &mut World) {
        while world.turn < 3_000 && world.town.wards().is_empty() {
            crate::step(world).expect("the founding village keeps living");
        }
        assert_ne!(world.town.wards(), []);
    }

    #[test]
    fn an_incomplete_site_does_not_expand_storage() {
        let mut world = World::founding(7);
        world.turn = FOUNDING_GRACE_TURNS;
        world.place_state_mut(Place::Granary).food = 18;
        world.buildings.at_mut(Place::Granary).push(Building {
            district: Place::Granary,
            plot: 1,
            kind: BuildingKind::Storehouse,
            started_turn: world.turn,
            work_done: 1,
            completed_turn: None,
        });
        let mut finished = world.clone();
        finished.buildings.at_mut(Place::Granary)[0].work_done = 2;
        finished.buildings.at_mut(Place::Granary)[0].completed_turn = Some(world.turn);
        world.settle();
        finished.settle();
        assert_eq!(world.place_state(Place::Granary).food, 18);
        assert_eq!(finished.place_state(Place::Granary).food, 20);
    }

    #[test]
    fn founding_village_builds_useful_projects_and_stops_at_capacity() {
        use std::collections::HashSet;

        let mut world = World::founding(7);
        assert_eq!(world.living().count(), 9);
        assert_eq!(world.core_completed_buildings(), 0);
        let mut paid = 0;
        while world.turn < 3_000 {
            let record = crate::step(&mut world).expect("the founding village keeps living");
            paid += record
                .agents
                .iter()
                .filter(|a| a.accepted && a.action == "build")
                .count();
        }
        assert_ne!(world.town.wards(), []);
        assert!(world.core_completed_buildings() >= Place::ALL.len());
        for district in Place::ALL {
            let limit = BuildingKind::for_district(district).useful_per_landmark() as usize;
            assert!(world.buildings.at(district).len() <= limit);
        }
        assert!(world.living().count() > 0);
        assert_eq!(
            paid,
            world
                .buildings
                .iter()
                .map(|b| usize::from(b.work_done))
                .sum::<usize>()
        );
        let plots: HashSet<_> = world
            .buildings
            .iter()
            .map(|b| (b.district.id(), b.plot))
            .collect();
        assert_eq!(plots.len(), world.buildings.iter().count());
        assert_eq!(
            world
                .events
                .iter()
                .filter(|e| e.action == "construction_complete" && !e.spoken && !e.divine)
                .count(),
            world.core_completed_buildings(),
        );
    }
}
