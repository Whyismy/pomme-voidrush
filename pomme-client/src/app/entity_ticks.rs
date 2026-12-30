//! `ClientLevel.tickEntities` for the living and the vehicles: they tick in
//! the order they came, whoever rides something right after it, and the local
//! player among them. So a boat has moved before its rower does, and a mob
//! pushes the player before or after their own tick.

use glam::DVec3;

use crate::app::core::{local_push_box, push_by_lids};
use crate::app::phases::in_game::GameState;
use crate::app::riding::{MOST_VEHICLES, Rides, is_pushable, world_of};
use crate::entity::prop::Prop;
use crate::entity::{EntityStore, ItemEntityStore, LivingEntity, model_entity};
use crate::net::sender::PacketSender;
use crate::physics::aabb::Aabb;
use crate::physics::ridden;
use crate::physics::vehicle::Place;
use crate::player::tab_list::TabList;
use crate::position::ChunkPos;
use crate::ui::hud::Scoreboard;

/// `EntityTickList`: who has a tick of their own, the first to come first.
// TODO: a mob whose chunk loads again goes to the end.
#[derive(Default)]
pub struct EntityTicks {
    order: Vec<i32>,
}

impl EntityTicks {
    /// `ClientLevel.addEntity`: whatever had the id before is gone.
    pub fn add(&mut self, id: i32) {
        self.remove(&[id]);
        self.order.push(id);
    }

    /// The player comes first in a new level.
    pub fn add_first(&mut self, id: i32) {
        self.remove(&[id]);
        self.order.insert(0, id);
    }

    pub fn remove(&mut self, ids: &[i32]) {
        self.order.retain(|id| !ids.contains(id));
    }

    pub fn clear(&mut self) {
        self.order.clear();
    }
}

/// One entity's turn, right after that of what it rides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Turn {
    id: i32,
    vehicle: Option<i32>,
}

/// The turns of a tick that are still to come, the local player's between
/// them.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Turns {
    before: Vec<Turn>,
    after: Vec<Turn>,
    /// Whether the player ticks: one whose vehicle doesn't, or who is dead and
    /// gone, doesn't either.
    pub player: bool,
}

impl Turns {
    /// Who ticks now, of those in `order`, and when: everybody but those
    /// whose vehicle has no turn, or who are `idle`, their riders with them.
    fn new(rides: Rides<'_>, order: &[i32], frozen: bool, idle: impl Fn(i32) -> bool) -> Self {
        let mut all = Vec::with_capacity(order.len());
        for &id in order {
            if !has_turns(rides, id, 0) {
                continue;
            }
            let vehicle = rides.vehicle_of(id);
            // Whoever rides something that ticks has their turn after it.
            if vehicle.is_some_and(|vehicle| has_turns(rides, vehicle, 0)) || idle(id) {
                continue;
            }
            let first = all.len();
            add_turns(rides, Turn { id, vehicle }, &idle, 0, &mut all);
            // `TickRateManager.isEntityFrozen`: only players, and what they
            // are on, go on in a frozen game.
            if frozen && !all[first..].iter().any(|turn| rides.is_player(turn.id)) {
                all.truncate(first);
            }
        }
        let at = all.iter().position(|turn| turn.id == rides.player);
        let after = at.map(|at| all.split_off(at + 1)).unwrap_or_default();
        if at.is_some() {
            all.pop();
        }
        Self {
            before: all,
            after,
            player: at.is_some(),
        }
    }
}

/// `ClientLevel.tickNonPassenger` and `tickPassenger`: `turn`, and one after
/// the other those of everybody on it.
fn add_turns(
    rides: Rides<'_>,
    turn: Turn,
    idle: &impl Fn(i32) -> bool,
    depth: usize,
    all: &mut Vec<Turn>,
) {
    all.push(turn);
    if depth == MOST_VEHICLES {
        return;
    }
    let vehicle = Some(turn.id);
    for &id in rides.riders(turn.id) {
        if has_turns(rides, id, depth) && !idle(id) {
            add_turns(rides, Turn { id, vehicle }, idle, depth + 1, all);
        }
    }
}

/// Whether `id` ticks one by one: displays and interactions only do if they
/// carry somebody who does (`tick_props`), and items, arrows and the like, for
/// which it matters less, tick elsewhere.
// TODO: whoever rides one of those is a tick behind it.
fn has_turns(rides: Rides<'_>, id: i32, depth: usize) -> bool {
    let vehicle = |id| rides.models.entities.get(id).map(|entity| entity.kind);
    let carries = |prop: &Prop| {
        depth < MOST_VEHICLES
            && (prop.passengers.iter()).any(|&rider| has_turns(rides, rider, depth + 1))
    };
    id == rides.player
        || rides.living.contains_key(&id)
        || vehicle(&id).is_some_and(model_entity::is_vehicle)
        || rides.props.get(id).is_some_and(carries)
}

impl GameState {
    /// A level goes with everybody in it, whether or not the server says so
    /// (`Minecraft.setLevel`).
    pub fn forget_entities(&mut self) {
        self.entity_store = EntityStore::new();
        self.entity_ticks.clear();
        self.item_entity_store = ItemEntityStore::new();
        self.falling_blocks.clear();
        self.interactions.clear();
        self.end_crystals.clear();
        self.item_frames.clear();
        self.lightning.clear();
        self.experience_orbs.clear();
        self.thrown_items.clear();
        self.model_entities.clear();
        self.paintings.clear();
        self.effect_clouds.clear();
        self.leashes.clear();
        self.firework_twinkles.clear();
        self.arrows.clear();
        self.fishing_hooks.clear();
        self.display_store.clear();
        self.name_store.clear();
        self.entity_positions.clear();
        self.silent_entities.clear();
        self.riding.carried.clear();
    }

    /// Who ticks now, and in which order.
    pub fn entity_turns(&self) -> Turns {
        let frozen = !self.tick_rate.runs_normally();
        let idle = |id| !self.is_ticking(id);
        Turns::new(self.rides(), &self.entity_ticks.order, frozen, idle)
    }

    /// `ClientLevel.isTickingEntity`: everything but players stands still
    /// where no chunk is loaded.
    pub fn is_ticking(&self, id: i32) -> bool {
        self.rides().is_player(id)
            || self.guided(id).is_some_and(|entity| {
                let at = entity.at().position;
                let chunk = |along: f64| (along.floor() as i32).div_euclid(16);
                let chunk = ChunkPos::new(chunk(at.x), chunk(at.z));
                self.chunk_store.get_chunk(&chunk).is_some()
            })
    }

    /// The ticks of everyone before the player, their vehicle last.
    pub fn tick_entities_before(
        &mut self,
        turns: &mut Turns,
        sender: &PacketSender,
        local_name: &str,
    ) {
        self.take_turns(std::mem::take(&mut turns.before), sender, local_name);
        self.player.boat = self.riding_vehicle_id.and_then(|id| self.hull(id));
    }

    /// The ticks of whoever is left, once the player had theirs.
    pub fn tick_entities_after(&mut self, turns: Turns, sender: &PacketSender, local_name: &str) {
        self.take_turns(turns.before, sender, local_name);
        self.take_turns(turns.after, sender, local_name);
    }

    fn take_turns(&mut self, turns: Vec<Turn>, sender: &PacketSender, local_name: &str) {
        let driven: Vec<i32> = self.driven_vehicles().collect();
        let push_box = local_push_box(self);
        for Turn { id, vehicle } in turns {
            let driven = driven.contains(&id);
            if self.entity_store.living.contains_key(&id) {
                self.tick_mob(id, vehicle, driven);
                let lids = std::mem::take(&mut self.entity_store.lid_pushes);
                // A passenger moves with its vehicle.
                if self.position_set && self.riding_vehicle_id.is_none() {
                    push_by_lids(self, lids);
                }
            } else if self.model_entities.entities.contains_key(&id) {
                self.tick_vehicle(id, vehicle, driven, sender);
            } else {
                self.tick_prop(id);
            }
            if let Some(push_box) = &push_box {
                self.push_player(id, push_box, local_name);
            }
            if let Some(mob) = self.entity_store.living.get_mut(&id) {
                mob.refresh_dimensions();
            }
            if let Some(vehicle) = vehicle {
                self.seat_rider(id, vehicle, driven);
            }
        }
    }

    /// `LivingEntity.tick`, or `rideTick` on a `vehicle`, but for its end.
    fn tick_mob(&mut self, id: i32, vehicle: Option<i32>, driven: bool) {
        let Some(mob) = self.entity_store.living.get_mut(&id) else {
            return;
        };
        if vehicle.is_some() {
            mob.velocity = DVec3::ZERO;
        }
        if driven || ridden::is_mount(mob.entity_type) {
            self.tick_mount(id, driven);
        } else {
            let obstacles = self.bumps_into(id, false);
            let boat = vehicle.and_then(|vehicle| self.hull(vehicle));
            let place = Place {
                world: world_of(
                    &self.chunk_store,
                    self.block_registry.block_state_table(),
                    &self.block_entity_anim,
                    &self.world_border,
                    &obstacles,
                ),
                fast_lava: self.player.fast_lava,
            };
            if let Some(mob) = self.entity_store.living.get_mut(&id) {
                mob.tick_moved(place, boat);
            }
        }
        let game_time = self.game_time();
        self.entity_store.tick_living(
            id,
            &self.chunk_store,
            self.block_registry.block_state_table(),
            self.player.position,
            self.server_simulation_distance,
            game_time,
        );
    }

    /// The turn of a display or an interaction that carries somebody.
    fn tick_prop(&mut self, id: i32) {
        let world = world_of(
            &self.chunk_store,
            self.block_registry.block_state_table(),
            &self.block_entity_anim,
            &self.world_border,
            &[],
        );
        let prop = if let Some(display) = self.display_store.displays.get_mut(&id) {
            display.tick(world);
            &mut display.prop
        } else if let Some(interaction) = self.interactions.entities.get_mut(&id) {
            interaction.prop.tick(world);
            &mut interaction.prop
        } else {
            return;
        };
        prop.ticked = true;
    }

    /// The ticks of all other displays and interactions: nobody can tell when
    /// in the tick they come, only that whoever rides something comes after
    /// it.
    pub fn tick_props(&mut self) {
        let world = world_of(
            &self.chunk_store,
            self.block_registry.block_state_table(),
            &self.block_entity_anim,
            &self.world_border,
            &[],
        );
        if self.tick_rate.runs_normally() {
            for display in self.display_store.displays.values_mut() {
                if !display.prop.ticked {
                    display.tick(world);
                }
            }
        }
        let props = self.props();
        let mut riding: Vec<(usize, i32, i32)> = (props.iter())
            .filter(|(_, prop)| !prop.ticked)
            .filter_map(|(id, prop)| {
                let below = std::iter::successors(prop.vehicle, |&id| props.get(id)?.vehicle);
                Some((below.take(MOST_VEHICLES).count(), id, prop.vehicle?))
            })
            .collect();
        riding.sort_unstable();
        for (_, id, vehicle) in riding {
            self.seat_rider(id, vehicle, false);
        }
        for (_, prop) in self.props_mut() {
            prop.ticked = false;
        }
    }

    /// `LivingEntity.pushEntities` and the end of `AbstractBoat.tick`: entity
    /// `id` pushes the player in `push_box` if they touch.
    fn push_player(&mut self, id: i32, push_box: &Aabb, local_name: &str) {
        let rides = self.rides();
        // `Entity.push`: whoever shares a vehicle doesn't.
        if rides.root_vehicle(id) == rides.root_vehicle(rides.player) {
            return;
        }
        let at = self.player.position;
        let (scoreboard, tab_list) = (&self.scoreboard, &self.tab_list);
        let allowed = |mob: &LivingEntity| may_push(mob, scoreboard, tab_list, local_name);
        let (chunks, blocks) = (&self.chunk_store, &self.block_registry);
        let yields = |mob: &LivingEntity| is_pushable(mob, chunks, blocks);
        let push = match self.model_entities.entities.get_mut(&id) {
            Some(boat) => {
                // Teams list a boat by its UUID too.
                let uuid = (self.name_store.entities.get(&id)).and_then(|named| named.uuid);
                let name = uuid.map_or_else(String::new, |uuid| uuid.to_string());
                (scoreboard.pushable_by(&name, local_name))
                    .then(|| boat.push_player(at, push_box))
                    .flatten()
            }
            None => (self.entity_store).push_player(id, at, push_box, allowed, yields),
        };
        // Nor does it move somebody who carries something.
        if let Some(push) = push.filter(|_| self.riding.carried.is_empty()) {
            *self.player.velocity += push;
        }
    }
}

/// `EntitySelector.pushableBy`, with the local player as the one pushed: the
/// team rules, and spectators.
fn may_push(
    pusher: &LivingEntity,
    scoreboard: &Scoreboard,
    tab_list: &TabList,
    local_name: &str,
) -> bool {
    let pusher_name = match pusher.player_uuid {
        Some(uuid) => match tab_list.players.get(&uuid) {
            // `Player.tick` sets `noPhysics` for spectators, so `Entity.push`
            // returns before any impulse.
            Some(info) if crate::player::is_spectator(info.game_mode) => return false,
            Some(info) => info.name.clone(),
            // TODO: keep the spawn-time profile name; a player dropped from
            // the tab list falls back to no team.
            None => return true,
        },
        None => pusher.uuid.to_string(),
    };
    scoreboard.pushable_by(&pusher_name, local_name)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use azalea_registry::builtin::EntityKind;

    use super::*;
    use crate::app::riding::Props;
    use crate::entity::components::{LookDirection, Position};
    use crate::entity::interaction::InteractionStore;
    use crate::entity::model_entity::ModelEntityStore;

    /// The player, 1, in a boat, 2, with a pig, 3, and a cow, 4, by itself: who
    /// ticks before the player and who after, in the tick list's `order`.
    fn turns(order: &[i32], frozen: bool, idle: &[i32]) -> Turns {
        let at = Position::default();
        let mob = |kind, vehicle| {
            let mut mob = LivingEntity::new(kind, at, LookDirection::default(), uuid::Uuid::nil());
            mob.vehicle = vehicle;
            mob
        };
        let living = HashMap::from([
            (3, mob(EntityKind::Pig, Some(2))),
            (4, mob(EntityKind::Cow, None)),
        ]);
        let mut models = ModelEntityStore::default();
        models.spawn(2, EntityKind::OakBoat, at, DVec3::ZERO, 0.0, 0.0);
        models.set_passengers(2, &[1, 3]);
        let rides = Rides {
            player: 1,
            vehicle: Some(2),
            carried: &[],
            hands: [None; 2],
            living: &living,
            models: &models,
            props: Props {
                displays: &HashMap::new(),
                interactions: &HashMap::new(),
            },
            protocol: crate::physics::vehicle::PROTOCOL_26_3,
        };
        Turns::new(rides, order, frozen, |id| idle.contains(&id))
    }

    /// Interactions 5 to 7: the player, 1, sits on 6, which sits on 5, and 7
    /// has only a display, 8, on it.
    #[test]
    fn what_carries_somebody_ticks_before_them() {
        let mut interactions = InteractionStore::default();
        for id in [5, 6, 7] {
            interactions.spawn(id, DVec3::ZERO, LookDirection::default());
        }
        for (id, it) in &mut interactions.entities {
            for (vehicle, riders) in [(5, [6]), (6, [1]), (7, [8])] {
                it.prop.board(*id, vehicle, &riders);
            }
        }
        let rides = Rides {
            player: 1,
            vehicle: Some(6),
            carried: &[],
            hands: [None; 2],
            living: &HashMap::new(),
            models: &ModelEntityStore::default(),
            props: Props {
                displays: &HashMap::new(),
                interactions: &interactions.entities,
            },
            protocol: crate::physics::vehicle::PROTOCOL_26_3,
        };
        let turns = Turns::new(rides, &[1, 7, 6, 5], false, |_| false);
        assert_eq!((ids(&turns.before), turns.player), (vec![5, 6], true));
        assert_eq!(turns.before[1].vehicle, Some(5));
        assert_eq!(rides.root_vehicle(1), 5);
    }

    fn ids(turns: &[Turn]) -> Vec<i32> {
        turns.iter().map(|turn| turn.id).collect()
    }

    /// Riders tick right after what they ride, wherever they are in the list.
    #[test]
    fn riders_tick_after_their_vehicle() {
        let first = turns(&[1, 2, 3, 4], false, &[]);
        assert_eq!(
            (ids(&first.before), ids(&first.after)),
            (vec![2], vec![3, 4])
        );
        assert!(first.player);
        let last = turns(&[4, 3, 2, 1], false, &[]);
        assert_eq!((ids(&last.before), ids(&last.after)), (vec![4, 2], vec![3]));
        assert_eq!(last.after[0].vehicle, Some(2));
    }

    /// A vehicle where no chunk is loaded doesn't tick, nor who sits on it;
    /// in a frozen game only players and what they are on do.
    #[test]
    fn some_have_no_turn() {
        let adrift = turns(&[1, 2, 3, 4], false, &[2]);
        assert_eq!(ids(&adrift.before), [4]);
        assert!(!adrift.player && adrift.after.is_empty());
        let frozen = turns(&[4, 2, 1, 3], true, &[]);
        assert_eq!(
            (ids(&frozen.before), ids(&frozen.after)),
            (vec![2], vec![3])
        );
    }

    /// Whoever comes ticks after those here, and one that comes again too, as
    /// a player who respawns does.
    #[test]
    fn entities_tick_in_the_order_they_came() {
        let mut ticks = EntityTicks::default();
        for id in [7, 3, 9] {
            ticks.add(id);
        }
        assert_eq!(ticks.order, [7, 3, 9]);
        ticks.add(7);
        assert_eq!(ticks.order, [3, 9, 7]);
        ticks.add_first(7);
        ticks.remove(&[3]);
        assert_eq!(ticks.order, [7, 9]);
    }
}
