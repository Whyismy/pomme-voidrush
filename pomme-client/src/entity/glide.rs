//! How an entity gets to where the server put it: `VecDeltaCodec`, which
//! turns the server's small moves into places, `InterpolationHandler`, which
//! spreads the way there over a few ticks, and what `ClientPacketListener`
//! does with the packets that say so.

use std::collections::VecDeque;

use azalea_registry::builtin::EntityKind;
use glam::DVec3;
use pomme_protocol::entity::PathStep;

use super::components::LookDirection;
use super::dimensions::EntityDimensions;
use crate::physics::block_shape::CollisionContext;
use crate::physics::collision::{CollisionWorld, no_collision};
use crate::physics::vehicle::{MTH_EPSILON, PROTOCOL_26_3};
use crate::version::session_protocol;

/// The ticks a way takes
/// (`InterpolationHandler.DEFAULT_INTERPOLATION_STEPS`).
const GLIDE_STEPS: i32 = 3;
/// How far an entity jumps rather than glides, squared
/// (`ClientPacketListener.TELEPORT_INTERPOLATION_THRESHOLD`).
const FURTHEST_GLIDE: f64 = 64.0 * 64.0;

/// `VecDeltaCodec.decode`: the place `delta` from `base`, both counted in
/// 4096ths of a block where it moves at all.
fn moved_from(base: DVec3, delta: DVec3) -> DVec3 {
    const STEPS: f64 = 4096.0;
    let along = |base: f64, delta: f64| {
        if delta == 0.0 {
            return base;
        }
        // `Math.round`: a half goes up.
        let steps = (base * STEPS).floor();
        let up = f64::from(base * STEPS - steps >= 0.5);
        (steps + up + delta * STEPS) / STEPS
    };
    DVec3::new(
        along(base.x, delta.x),
        along(base.y, delta.y),
        along(base.z, delta.z),
    )
}

/// Where an entity is and which way it faces.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pose {
    pub position: DVec3,
    pub y_rot: f32,
    pub x_rot: f32,
}

impl Pose {
    pub fn new(position: DVec3, look: LookDirection) -> Self {
        Self {
            position,
            y_rot: look.y_rot_deg(),
            x_rot: look.x_rot_deg(),
        }
    }

    pub fn look(&self) -> LookDirection {
        LookDirection::new(self.y_rot, self.x_rot)
    }

    fn shift(&mut self, by: DVec3, y_rot: f32, x_rot: f32) {
        self.position += by;
        self.y_rot += y_rot;
        self.x_rot += x_rot;
    }

    /// The rotation `share` of the way to `to`, the short way round.
    fn turned_to(&self, to: &Self, share: f32) -> (f32, f32) {
        (
            self.y_rot + share * super::wrap_degrees(to.y_rot - self.y_rot),
            self.x_rot + share * (to.x_rot - self.x_rot),
        )
    }

    /// `Entity.setRot`.
    fn settled(self) -> Self {
        Self {
            y_rot: self.y_rot % 360.0,
            x_rot: (self.x_rot % 360.0).clamp(-90.0, 90.0),
            ..self
        }
    }

    /// Whether the way to `position` is too far to glide.
    fn is_far_from(&self, position: DVec3) -> bool {
        self.position.distance_squared(position) > FURTHEST_GLIDE
    }
}

/// Where the server puts an entity: what it leaves out stays as it is, or as
/// it was going to be.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sent<'a> {
    position: Option<DVec3>,
    /// `y_rot` and `x_rot`.
    rotation: Option<(f32, f32)>,
    /// The places it passed on the way to `position`, that one the last.
    path: &'a [PathStep],
}

/// What makes an entity's way there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gait {
    /// `InterpolationHandler.NO_OP`: it is there at once.
    Jump,
    /// `LinearInterpolationHandler`, and before 26.3 everyone's: each tick an
    /// even share of what is left, for so many ticks. With none it is there at
    /// once, and was a tick ago.
    Even(i32),
    /// `SteppedInterpolationHandler`: one place after another, each as many
    /// ticks from the last as the server took, or else as many as it lets
    /// pass between two moves (`EntityType.updateInterval`).
    Stops(i32),
}

impl Gait {
    /// That of a living thing (`LivingEntity.createInterpolationHandler`).
    pub fn of_living(kind: EntityKind) -> Self {
        Self::of_living_in(kind, session_protocol())
    }

    /// That of what has a `LinearInterpolationHandler` as it comes.
    pub fn even() -> Self {
        Self::Even(GLIDE_STEPS)
    }

    fn of_living_in(kind: EntityKind, protocol: i32) -> Self {
        match kind {
            EntityKind::Shulker => Self::Jump,
            _ if protocol < PROTOCOL_26_3 => Self::even(),
            EntityKind::Allay | EntityKind::Mannequin | EntityKind::Player => Self::Stops(2),
            _ => Self::Stops(3),
        }
    }
}

/// What came of sending an entity somewhere.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    /// It is there at once.
    There(Pose),
    /// And was a tick ago (`Entity.snapTo`).
    Always(Pose),
    /// It is off to there now (`Entity.onInterpolationStart`).
    New,
    /// It was going there already.
    Same,
}

/// `InterpolationHandler`: an entity's way to where the server put it, what
/// moves it meanwhile added to the way.
#[derive(Clone, Debug, Default)]
pub struct Glide {
    /// `VecDeltaCodec.base`: what the server's next small move starts from.
    base: DVec3,
    /// Where it is going, or was (`interpolationData`).
    to: Pose,
    /// Where its last tick left it (`lastPositionAndRotation`).
    left: Pose,
    pace: Pace,
}

#[derive(Clone, Debug)]
enum Pace {
    /// The ticks left.
    Even(i32),
    Stops(Stops),
}

impl Default for Pace {
    fn default() -> Self {
        Self::Even(0)
    }
}

/// `SteppedInterpolationHandler.InterpolationData`.
// TODO: hurry when the server ticks faster than 20 times a second
// (`Level.getRelativeTickSpeed`).
#[derive(Clone, Debug)]
struct Stops {
    /// `lastStepPosRot`: the stop before those `ahead`.
    from: Pose,
    /// Each with the ticks there from the one before.
    ahead: VecDeque<(Pose, i32)>,
    /// The ticks from one move of the server's to the next.
    interval: i32,
    /// The ticks it is past `from` (`currentStepTicks`), those it needs for
    /// all of `ahead` (`remainingTicks`), and how many it makes in one, more
    /// where the stops pile up (`interpolationSpeed`).
    past: f32,
    needs: f32,
    speed: f32,
}

impl Default for Stops {
    fn default() -> Self {
        Self {
            from: Pose::default(),
            ahead: VecDeque::new(),
            interval: GLIDE_STEPS,
            past: 1.0,
            needs: 0.0,
            speed: 1.0,
        }
    }
}

impl Stops {
    fn add(&mut self, stop: Pose, ticks: i32) {
        self.ahead.push_back((stop, ticks));
        self.needs += ticks as f32;
    }

    /// `addSteps`: on from `last`, where it was going, to `to` by way of
    /// `path`, turning evenly all the way.
    fn add_path(&mut self, last: &Pose, to: Pose, path: &[PathStep]) {
        let turns = (last.y_rot, last.x_rot) != (to.y_rot, to.x_rot);
        let all: i32 = path.iter().map(|step| step.ticks).sum();
        let mut gone = 0;
        for step in path {
            gone += step.ticks;
            let mut stop = Pose {
                position: step.position,
                ..to
            };
            if turns {
                (stop.y_rot, stop.x_rot) = last.turned_to(&to, gone as f32 / all as f32);
            }
            self.add(stop, step.ticks);
        }
    }

    /// `getNewPositionAndRotation` and `advance`: a tick further on the way to
    /// `to`, the last stop.
    fn next(&mut self, to: Pose) -> Pose {
        let now = loop {
            let Some(&(stop, ticks)) = self.ahead.front() else {
                break to;
            };
            let ticks = ticks as f32;
            if self.past < ticks {
                let share = self.past / ticks;
                let (y_rot, x_rot) = self.from.turned_to(&stop, share);
                break Pose {
                    position: self.from.position
                        + (stop.position - self.from.position) * f64::from(share),
                    y_rot,
                    x_rot,
                };
            }
            self.past -= ticks;
            self.from = stop;
            self.ahead.pop_front();
        };
        let interval = self.interval as f32;
        let due = (self.needs / interval).max(1.0);
        self.speed += 1.0 / interval * (due - self.speed);
        if self.speed < self.needs {
            self.past += self.speed;
            self.needs -= self.speed;
        } else {
            self.past += self.needs;
            self.needs = 0.0;
            self.speed = 1.0;
        }
        now
    }
}

impl Glide {
    /// That of something the server just put at `position`.
    pub fn at(position: DVec3) -> Self {
        Self {
            base: position,
            ..Self::default()
        }
    }

    /// Where the server last put it.
    pub fn base(&self) -> DVec3 {
        self.base
    }

    /// `Entity.moveOrInterpolateTo`: sends what is `at` some place to another.
    fn send(&mut self, at: Pose, sent: Sent<'_>, gait: Gait) -> Way {
        let goal = self.goal();
        let was = goal.unwrap_or(at);
        let (y_rot, x_rot) = sent.rotation.unwrap_or((was.y_rot, was.x_rot));
        let to = Pose {
            position: sent.position.unwrap_or(was.position),
            y_rot,
            x_rot,
        };
        match gait {
            Gait::Jump => return Way::There(to.settled()),
            Gait::Even(0) => {
                self.cancel();
                return Way::Always(to);
            }
            _ if goal == Some(to) => return Way::Same,
            Gait::Even(steps) => self.pace = Pace::Even(steps),
            Gait::Stops(interval) => {
                let mut stops = match std::mem::take(&mut self.pace) {
                    Pace::Stops(stops) => stops,
                    Pace::Even(_) => Stops::default(),
                };
                stops.interval = interval;
                if stops.ahead.is_empty() {
                    stops.from = at;
                    stops.past = 1.0;
                }
                if sent.path.is_empty() || to.position == self.to.position {
                    stops.add(to, interval);
                } else {
                    stops.add_path(&self.to, to, sent.path);
                }
                self.pace = Pace::Stops(stops);
            }
        }
        self.to = to;
        self.left = at;
        Way::New
    }

    pub fn cancel(&mut self) {
        match &mut self.pace {
            Pace::Even(steps) => *steps = 0,
            Pace::Stops(stops) => {
                stops.ahead.clear();
                stops.needs = 0.0;
                stops.speed = 1.0;
            }
        }
    }

    fn is_on(&self) -> bool {
        match &self.pace {
            Pace::Even(steps) => *steps > 0,
            Pace::Stops(stops) => !stops.ahead.is_empty(),
        }
    }

    /// Where it is on its way to, while it is.
    pub fn goal(&self) -> Option<Pose> {
        self.is_on().then_some(self.to)
    }

    /// Whether something moved it from its way since its last tick, for which
    /// `step` then needs room at the goal.
    pub fn strayed(&self, at: DVec3) -> bool {
        self.is_on() && at != self.left.position
    }

    /// `interpolate`: a tick further for a body of `dims` now at `at`.
    pub fn step(
        &mut self,
        at: Pose,
        dims: impl FnOnce() -> EntityDimensions,
        world: CollisionWorld<'_>,
    ) -> Pose {
        if !self.is_on() {
            self.cancel();
            return at;
        }
        // From 26.3 on it doesn't mind having moved a hair by itself.
        let since = at.position - self.left.position;
        let hair = if session_protocol() >= PROTOCOL_26_3 {
            MTH_EPSILON
        } else {
            0.0
        };
        let has_room = || self.has_room(since, at.position.y, dims(), world);
        let since = if since.length_squared() > hair && has_room() {
            since
        } else {
            DVec3::ZERO
        };
        let (y_rot, x_rot) = (at.y_rot - self.left.y_rot, at.x_rot - self.left.x_rot);
        self.shift(since, y_rot, x_rot);
        let to = self.to;
        let now = match &mut self.pace {
            Pace::Even(steps) => {
                let share = 1.0 / f64::from(*steps);
                *steps -= 1;
                let turn = |from: f32, by: f64| (f64::from(from) + share * by) as f32;
                let y_off = f64::from(to.y_rot) - f64::from(at.y_rot);
                Pose {
                    position: at.position + (to.position - at.position) * share,
                    y_rot: turn(at.y_rot, wrap_degrees_f64(y_off)),
                    x_rot: turn(at.x_rot, f64::from(to.x_rot) - f64::from(at.x_rot)),
                }
            }
            Pace::Stops(stops) => stops.next(to),
        };
        self.left = now.settled();
        self.left
    }

    /// `applyPredictedMovement`: something other than the entity itself moved
    /// it `by` some way to `y`, which from 26.3 on its goal goes along with at
    /// once.
    pub fn moved(&mut self, by: DVec3, y: f64, dims: EntityDimensions, world: CollisionWorld<'_>) {
        if session_protocol() >= PROTOCOL_26_3 {
            if self.has_room(by, y, dims, world) {
                self.shift(by, 0.0, 0.0);
            }
            self.left.position += by;
        }
    }

    /// Whether the entity, now at the height `y`, fits in where its goal would
    /// go `by` some way.
    fn has_room(
        &self,
        by: DVec3,
        y: f64,
        dims: EntityDimensions,
        world: CollisionWorld<'_>,
    ) -> bool {
        let there = dims.make_bounding_box(self.to.position + by);
        no_collision(world, &there, &CollisionContext::entity(y, false, false))
    }

    fn shift(&mut self, by: DVec3, y_rot: f32, x_rot: f32) {
        self.to.shift(by, y_rot, x_rot);
        if let Pace::Stops(stops) = &mut self.pace {
            stops.from.shift(by, y_rot, x_rot);
            for (stop, _) in &mut stops.ahead {
                stop.shift(by, y_rot, x_rot);
            }
        }
    }
}

/// Whatever glides where the server says: the living, what is drawn as a
/// model of its own, displays and interactions.
pub trait Guided {
    fn at(&self) -> Pose;
    fn set_at(&mut self, to: Pose);
    /// That of the last tick (`xo` and `yRotO`).
    fn was_at(&self) -> Pose;
    fn set_was_at(&mut self, to: Pose);
    fn velocity(&mut self) -> &mut DVec3;
    fn on_ground(&self) -> bool;
    fn set_on_ground(&mut self, on_ground: bool);
    fn glide(&self) -> &Glide;
    fn glide_mut(&mut self) -> &mut Glide;
    fn gait(&self) -> Gait;

    /// `Entity.onInterpolationStart`: the server sent it somewhere new.
    fn sent_on(&mut self) {}

    /// Where it is going, or is (`PositionMoveRotation.of`).
    fn goal(&self) -> Pose {
        self.glide().goal().unwrap_or_else(|| self.at())
    }

    fn send(&mut self, sent: Sent<'_>) {
        let (at, gait) = (self.at(), self.gait());
        match self.glide_mut().send(at, sent, gait) {
            Way::There(there) => self.set_at(there),
            Way::Always(there) => self.put(there),
            Way::New => self.sent_on(),
            Way::Same => {}
        }
    }

    /// `Entity.snapTo`: it is there, and was a tick ago.
    fn put(&mut self, to: Pose) {
        self.set_at(to);
        self.set_was_at(self.at());
    }

    /// `handleMoveEntity`: the server moved it `by` so much, along `path` if
    /// that is known, and turned it. What this client moves itself
    /// (`driven`) only notes where the next move starts.
    fn moved(
        &mut self,
        by: Option<DVec3>,
        rotation: Option<(f32, f32)>,
        path: &[PathStep],
        on_ground: bool,
        driven: bool,
    ) {
        let base = self.glide().base;
        let mut end = by.map_or(base, |by| moved_from(base, by));
        let path: Vec<PathStep> = path
            .iter()
            .scan(base, |at, step| {
                *at = moved_from(*at, step.position);
                Some(PathStep {
                    position: *at,
                    ..*step
                })
            })
            .collect();
        if let Some(last) = path.last() {
            end = last.position;
        }
        self.glide_mut().base = end;
        if driven {
            return;
        }
        self.send(Sent {
            position: by.map(|_| end),
            rotation,
            path: &path,
        });
        self.set_on_ground(on_ground);
    }

    /// `handleEntityPositionSync`: the server says where it is, as
    /// `handleMoveEntity` has it, but for one that doesn't tick (`ticks`) or
    /// is far from there, which is there at once. Whether it doesn't glide.
    fn synced(
        &mut self,
        to: Pose,
        path: &[PathStep],
        on_ground: bool,
        driven: bool,
        ticks: bool,
    ) -> bool {
        self.glide_mut().base = to.position;
        if driven {
            return false;
        }
        if ticks && !self.at().is_far_from(to.position) {
            self.send(Sent {
                position: Some(to.position),
                rotation: Some((to.y_rot, to.x_rot)),
                path,
            });
        } else {
            self.put(to);
        }
        self.set_on_ground(on_ground);
        self.glide().goal().is_none()
    }

    /// `ClientPacketListener.setValuesFromPositionPacket`: it is off `to`
    /// some place with a new speed, or there at once if that is far or it
    /// `may_glide` nowhere; it was at `old` then. Whether it is.
    fn teleported(&mut self, to: Pose, velocity: DVec3, old: Pose, may_glide: bool) -> bool {
        let at_once = !may_glide || self.goal().is_far_from(to.position);
        if at_once {
            self.set_at(to);
            self.set_was_at(old);
        } else {
            self.send(Sent {
                position: Some(to.position),
                rotation: Some((to.y_rot, to.x_rot)),
                path: &[],
            });
        }
        *self.velocity() = velocity;
        at_once
    }
}

/// `Mth.wrapDegrees`.
pub fn wrap_degrees_f64(degrees: f64) -> f64 {
    let turned = degrees % 360.0;
    if turned >= 180.0 {
        turned - 360.0
    } else if turned < -180.0 {
        turned + 360.0
    } else {
        turned
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::block::BlockStateTable;
    use crate::world::chunk::ChunkStore;

    fn at(x: f64) -> Pose {
        Pose {
            position: DVec3::new(x, 80.0, 0.0),
            ..Pose::default()
        }
    }

    fn to(x: f64) -> Sent<'static> {
        Sent {
            position: Some(at(x).position),
            ..Sent::default()
        }
    }

    /// Where `glide` has a body in the air go from `from` in its next tick.
    fn glided(glide: &mut Glide, from: Pose) -> Pose {
        let horse = || EntityDimensions::of(EntityKind::Horse);
        let chunks = ChunkStore::new(2);
        let world = CollisionWorld::new(&chunks, BlockStateTable::native());
        glide.step(from, horse, world)
    }

    fn x_after(glide: &mut Glide, x: f64) -> f64 {
        glided(glide, at(x)).position.x
    }

    /// A small move counts from the place before it in 4096ths of a block,
    /// but leaves alone what doesn't move.
    #[test]
    fn a_small_move_starts_from_a_round_place() {
        let base = DVec3::new(5.9, -60.0, 0.3);
        let moved = moved_from(base, DVec3::new(100.0 / 4096.0, 0.0, -1.0));
        assert_eq!(moved.x, (24166.0 + 100.0) / 4096.0);
        assert_eq!(moved.y, -60.0);
        assert_eq!(moved.z, (1229.0 - 4096.0) / 4096.0);
        assert_eq!(moved_from(base, DVec3::ZERO), base);
        // A half goes up.
        let half = DVec3::new(-2.5, 0.0, 0.0) / 4096.0;
        assert_eq!(moved_from(half, DVec3::X).x, (4096.0 - 2.0) / 4096.0);
    }

    /// Sent on before it arrived, a boat starts three ticks to the new place
    /// from where it is.
    #[test]
    fn a_glide_turns_to_where_it_is_sent_next() {
        let mut glide = Glide::default();
        glide.send(at(0.0), to(3.0), Gait::even());
        let one = x_after(&mut glide, 0.0);
        assert!((one - 1.0).abs() < 1.0e-9);
        glide.send(at(one), to(6.0), Gait::even());
        let two = x_after(&mut glide, one);
        assert!((two - (1.0 + 5.0 / 3.0)).abs() < 1.0e-9);
        // What it moves by itself moves the goal along.
        let three = x_after(&mut glide, two + 0.5);
        assert!((three - (two + 0.5 + (6.0 - two) / 2.0)).abs() < 1.0e-9);
        assert_eq!(glide.goal().map(|to| to.position.x), Some(6.5));
        assert!((x_after(&mut glide, three) - 6.5).abs() < 1.0e-9);
        assert_eq!(glide.goal(), None);
    }

    /// It strays where something else moves it while it is on its way.
    #[test]
    fn a_glide_notices_what_else_moves_it() {
        let mut glide = Glide::default();
        assert!(!glide.strayed(at(1.0).position));
        glide.send(at(0.0), to(3.0), Gait::even());
        let x = x_after(&mut glide, 0.0);
        assert!(!glide.strayed(at(x).position));
        assert!(glide.strayed(at(x + 0.5).position));
    }

    /// From 26.3 on a mount passes every place it was sent to on the way, a
    /// little faster while there are more to come.
    #[test]
    fn a_mounts_glide_passes_every_stop() {
        let mut glide = Glide::default();
        glide.send(at(0.0), to(3.0), Gait::Stops(3));
        let mut x = x_after(&mut glide, 0.0);
        assert!((x - 1.0).abs() < 1.0e-6);
        glide.send(at(x), to(6.0), Gait::Stops(3));
        x = x_after(&mut glide, x);
        assert!((x - 2.0).abs() < 1.0e-6);
        // Five ticks to go when three are its pace: a third nearer to 5/3.
        let hurried = 1.0 + (5.0 / 3.0 - 1.0) / 3.0;
        x = x_after(&mut glide, x);
        assert!((x - (2.0 + hurried)).abs() < 1.0e-6);
        for _ in 0..3 {
            x = x_after(&mut glide, x);
        }
        assert_eq!((x, glide.goal()), (6.0, None));
    }

    /// A path takes the ticks the server says it took, turning all the way
    /// from where the last one ended.
    #[test]
    fn a_path_is_walked_as_the_server_walked_it() {
        let mut glide = Glide::default();
        let path = [(1.0, 1), (4.0, 2)].map(|(x, ticks)| PathStep {
            position: at(x).position,
            ticks,
        });
        let sent = Sent {
            rotation: Some((90.0, 30.0)),
            path: &path,
            ..to(4.0)
        };
        glide.send(at(0.0), sent, Gait::Stops(3));
        let mut pose = at(0.0);
        for (x, y_rot) in [(1.0, 30.0), (2.5, 60.0), (4.0, 90.0)] {
            pose = glided(&mut glide, pose);
            assert!((pose.position.x - x).abs() < 1.0e-6, "{pose:?}");
            assert!((pose.y_rot - y_rot).abs() < 1.0e-4, "{pose:?}");
        }
        assert_eq!(glide.goal(), None);
    }

    /// Turned without being moved, an entity keeps to its way, and a shulker
    /// doesn't glide at all.
    #[test]
    fn a_turn_keeps_the_way() {
        let turn = Sent {
            rotation: Some((40.0, 0.0)),
            ..Sent::default()
        };
        let mut glide = Glide::default();
        glide.send(at(0.0), to(3.0), Gait::even());
        glide.send(at(0.0), turn, Gait::even());
        let goal = glide.goal().unwrap();
        assert_eq!((goal.position.x, goal.y_rot), (3.0, 40.0));
        let shulker = Gait::of_living_in(EntityKind::Shulker, PROTOCOL_26_3);
        let there = Glide::default().send(at(0.0), to(3.0), shulker);
        assert_eq!(there, Way::There(at(3.0)));
    }

    /// Only from 26.3 on do the living glide by stops, a player's as often as
    /// it is sent.
    #[test]
    fn how_the_living_glide_goes_by_the_version() {
        let gait = Gait::of_living_in;
        assert_eq!(gait(EntityKind::Horse, 776), Gait::even());
        assert_eq!(gait(EntityKind::Horse, PROTOCOL_26_3), Gait::Stops(3));
        assert_eq!(gait(EntityKind::Player, PROTOCOL_26_3), Gait::Stops(2));
    }
}
