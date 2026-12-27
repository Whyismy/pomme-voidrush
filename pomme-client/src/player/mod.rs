mod block_level;
mod block_rules;
pub mod block_use;
#[cfg(test)]
mod click_tests;
pub mod cooldowns;
pub mod creative_click;
mod cushion;
pub mod enchantments;
pub mod entity_use;
pub mod hand_equip;
pub mod held_after;
pub mod interaction;
pub mod inventory;
pub mod item_use;
pub mod menu_click;
pub mod menu_results;
mod placement;
pub mod tab_list;

use glam::{dvec2, dvec3};
use inventory::Inventory;

use crate::attribute::{
    AttributeKind, AttributeMap, AttributeModifier, AttributeModifierOperation,
};
use crate::entity::HURT_DURATION;
use crate::entity::components::{LookDirection, Position, Velocity};
use crate::physics::aabb::Aabb;
use crate::physics::movement::SPRINT_SPEED_MODIFIER;
use crate::physics::vehicle::PROTOCOL_26_3;
use crate::world::block::model::Direction;
use crate::world::block::{BlockStateTable, Fluid, FluidKind};

pub const MAX_AIR_SUPPLY: i32 = 300;
// Vanilla stores player dimensions/eye heights as floats and only widens them
// when combining them with double-precision positions and AABBs.
#[cfg(test)]
pub const PLAYER_HALF_WIDTH: f64 = (0.6_f32 / 2.0_f32) as f64;
pub const STANDING_HEIGHT: f64 = 1.8_f32 as f64;
pub const CROUCH_HEIGHT: f64 = 1.5_f32 as f64;
pub const SWIMMING_HEIGHT: f64 = 0.6_f32 as f64;
pub const STANDING_EYE_HEIGHT: f32 = 1.62;
pub const CROUCH_EYE_HEIGHT: f32 = 1.27;
pub const SWIMMING_EYE_HEIGHT: f32 = 0.4;
const SLEEPING_EYE_HEIGHT: f32 = 0.2;
// Entity.checkInsideBlocks passes the float literal through AABB's double API.
const INSIDE_BLOCK_MARGIN: f64 = 1.0e-5_f32 as f64;
const DROWN_DAMAGE_THRESHOLD: i32 = -20;
const DROWN_DAMAGE: f32 = 2.0;
const AIR_RECOVERY_RATE: i32 = 4;

// TODO: migrate the remaining raw `game_mode == N` checks to shared constants
// or an enum.
/// Matches vanilla GameType.isSurvival(): Survival (0) or Adventure (2).
pub fn is_survival(game_mode: u8) -> bool {
    game_mode == 0 || game_mode == 2
}

/// Matches vanilla GameType.isCreative(): Creative (1).
pub fn is_creative(game_mode: u8) -> bool {
    game_mode == 1
}

/// `StringUtil.isValidPlayerName`, which `ExtraCodecs.PLAYER_NAME` enforces
/// before a profile can be looked up by name.
pub fn valid_player_name(name: &str) -> bool {
    name.chars().count() <= 16 && name.chars().all(|c| ('!'..='~').contains(&c))
}

/// Spectator (3).
pub fn is_spectator(game_mode: u8) -> bool {
    game_mode == 3
}

fn is_water_block(state: azalea_block::BlockState, block_state_table: BlockStateTable) -> bool {
    block_state_table.block_state_data(state).fluid().kind == FluidKind::Water
}

/// Whether eyes at `eye_y` are in `kind`, by the fluids of their own column.
/// Before 26.1 (`Entity.updateFluidOnEyes`) their block's fluid has to stand
/// over them; from then on (`EntityFluidInteraction.update`) level with them
/// is enough. In 26.3 a source under a solid ceiling (`roofed`) reaches it
/// (`FluidState.getHeightForCamera`).
fn eyes_in_fluid(
    fluid_at: impl Fn(i32) -> Fluid,
    roofed: impl Fn(i32) -> bool,
    kind: FluidKind,
    eye_y: f64,
    protocol: i32,
) -> bool {
    let height = |y: i32| {
        let fluid = fluid_at(y);
        let full =
            || fluid_at(y + 1).kind == kind || protocol >= 777 && fluid.is_source() && roofed(y);
        (fluid.kind == kind).then(|| if full() { 1.0 } else { fluid.height() })
    };
    let eyes = eye_y.floor() as i32;
    if protocol < 775 {
        return height(eyes).is_some_and(|height| f64::from(eyes as f32 + height) > eye_y);
    }
    // Eyes on the line between two blocks are in both.
    [eyes - 1, eyes]
        .into_iter()
        .any(|y| height(y).is_some_and(|height| eye_y <= f64::from(y) + f64::from(height)))
}

#[inline]
fn vanilla_vec3_normalize(v: glam::DVec3) -> glam::DVec3 {
    let length = v.length();
    if length < f64::from(1.0e-5_f32) {
        glam::DVec3::ZERO
    } else {
        v / length
    }
}

/// `Direction.Plane.HORIZONTAL` order.
const HORIZONTAL: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

#[cfg(test)]
fn water_flow_at(
    chunks: &crate::world::chunk::ChunkStore,
    block_state_table: BlockStateTable,
    x: i32,
    y: i32,
    z: i32,
    state_fluid: Fluid,
) -> glam::DVec3 {
    debug_assert_eq!(state_fluid.kind, FluidKind::Water);
    fluid_flow_at(
        |x, y, z| chunks.get_block_state(x, y, z),
        block_state_table,
        x,
        y,
        z,
        state_fluid,
    )
}

/// Vanilla `FlowingFluid.getFlow` for the water or lava at `x, y, z`
/// (`state_fluid`), reading blocks through `block_at`: toward lower
/// neighbours of the same fluid (or empty ones over it), down a falling
/// one's sides against solid faces, normalised.
pub(crate) fn fluid_flow_at(
    block_at: impl Fn(i32, i32, i32) -> azalea_block::BlockState,
    block_state_table: BlockStateTable,
    x: i32,
    y: i32,
    z: i32,
    state_fluid: Fluid,
) -> glam::DVec3 {
    // `FlowingFluid.affectsFlow`: empty, or the same fluid.
    let affects_flow = |f: Fluid| f.kind == FluidKind::Empty || f.kind == state_fluid.kind;
    let chunks = BlockAt(&block_at);
    let own_height = state_fluid.height();
    let mut flow_x = 0.0_f64;
    let mut flow_z = 0.0_f64;

    for direction in HORIZONTAL {
        let [dx, _, dz] = direction.offset();
        let nx = x + dx;
        let nz = z + dz;
        let neighbor_state = chunks.get_block_state(nx, y, nz);
        let neighbor_block_state_data = block_state_table.block_state_data(neighbor_state);
        let neighbor_fluid = neighbor_block_state_data.fluid();
        if !affects_flow(neighbor_fluid) {
            continue;
        }

        let mut neighbor_height = neighbor_fluid.height();
        let mut distance = 0.0_f32;
        if neighbor_height == 0.0 {
            let below_fluid = block_state_table
                .block_state_data(chunks.get_block_state(nx, y - 1, nz))
                .fluid();
            if !neighbor_block_state_data.blocks_motion() && affects_flow(below_fluid) && {
                neighbor_height = below_fluid.height();
                neighbor_height > 0.0
            } {
                distance = own_height - (neighbor_height - 0.888_888_9_f32);
            }
        } else if neighbor_height > 0.0 {
            distance = own_height - neighbor_height;
        }
        if distance != 0.0 {
            flow_x += f64::from((dx as f32) * distance);
            flow_z += f64::from((dz as f32) * distance);
        }
    }

    let mut flow = dvec3(flow_x, 0.0, flow_z);
    if state_fluid.falling {
        for direction in HORIZONTAL {
            let [dx, _, dz] = direction.offset();
            let nx = x + dx;
            let nz = z + dz;
            let solid_face = |by| {
                let state = chunks.get_block_state(nx, by, nz);
                let block_state_data = block_state_table.block_state_data(state);
                let same_fluid = block_state_data.fluid().kind == state_fluid.kind;
                !same_fluid
                    && !matches!(block_state_data.id(), "ice" | "frosted_ice")
                    && block_state_data.is_full_face_sturdy(direction) == Some(true)
            };
            if solid_face(y) || solid_face(y + 1) {
                flow = vanilla_vec3_normalize(flow) + dvec3(0.0, -6.0, 0.0);
                break;
            }
        }
    }
    vanilla_vec3_normalize(flow)
}

/// A block lookup with `ChunkStore`'s spelling, for [`fluid_flow_at`].
struct BlockAt<'a, F>(&'a F);

impl<F: Fn(i32, i32, i32) -> azalea_block::BlockState> BlockAt<'_, F> {
    fn get_block_state(&self, x: i32, y: i32, z: i32) -> azalea_block::BlockState {
        (self.0)(x, y, z)
    }
}

/// Vanilla `getTicksRequiredToFreeze`.
pub const FREEZE_TICKS: i32 = 140;

pub struct LocalPlayer {
    pub position: Position,
    pub prev_position: Position,
    pub velocity: Velocity,
    pub look_dir: LookDirection,
    pub prev_look_dir: LookDirection,
    /// `yHeadRot`: where the last tick turned the head to, or a boat since.
    /// The mouse turns only the rest of the player.
    pub head_y_rot: f32,
    pub on_ground: bool,
    /// Vanilla `Entity.fallDistance`.
    pub fall_distance: f64,
    pub health: f32,
    pub death_time: u32,
    pub absorption: f32,
    pub max_health: f32,
    /// `camera_distance` attribute (`UpdateAttributes`); how far the
    /// third-person camera backs off before wall collision.
    pub camera_distance: f32,
    pub attributes: AttributeMap,
    pub hurt_time: u8,
    /// Vanilla `invulnerableTime`: 20 ticks from a hit, while a heal still
    /// flashes the hearts.
    pub invulnerable_time: u8,
    /// `Entity.DATA_TICKS_FROZEN`: powder snow's chill, the hearts freeze at
    /// [`FREEZE_TICKS`].
    pub ticks_frozen: i32,
    /// Vanilla `LocalPlayer.spinningEffectIntensity` (Nausea's screen warp)
    /// and last tick's.
    pub spinning_intensity: f32,
    pub prev_spinning_intensity: f32,
    pub hurt_dir: f32,
    flash_on_set_health: bool,
    pub food: u32,
    pub armor: u32,
    pub saturation: f32,
    pub inventory: Inventory,
    pub cooldowns: cooldowns::ItemCooldowns,
    pub sprinting: bool,
    /// The physical CROUCHING pose, chosen by `Player.updatePlayerPose`.
    pub crouching: bool,
    /// The wings of the elytra the player may wear.
    pub elytra: crate::entity::ElytraAnim,
    /// The player's cape.
    pub cape: crate::entity::CapeAnim,
    /// Vanilla `fallFlyTicks`: how long the player has glided.
    pub fall_fly_ticks: u32,
    /// Vanilla `stuckSpeedMultiplier`: what the block the player is stuck
    /// in (a cobweb) scales its next move by; zero when in none.
    pub stuck_speed: glam::DVec3,
    /// The player opened its elytra this tick: the server is still to be
    /// told (`START_FALL_FLYING`).
    pub start_fall_flying: bool,
    /// `LocalPlayer`'s private `crouching` movement flag.
    pub movement_crouching: bool,
    /// What the server lets this player do, 0 to 4 (vanilla
    /// `LocalPlayer.permissionLevel`); game masters are 2 and up.
    pub permission_level: u8,
    // TODO: remaining Abilities fields - invulnerable, instabuild, may_build
    pub flying: bool,
    pub may_fly: bool,
    pub fly_speed: f32,
    pub walk_speed: f32,
    pub jump_trigger_time: u32,
    pub no_jump_delay: u32,
    pub was_jump_pressed: bool,
    /// Vanilla `jumpRidingTicks`: ride-jump charge ticks; negative counts up
    /// through the post-jump refractory window.
    pub jump_riding_ticks: i32,
    /// Vanilla `jumpRidingScale`: jump-bar fill, 0..=1.
    pub jump_riding_scale: f32,
    /// Vanilla `onUpdateAbilities`: a locally toggled `flying` still has to be
    /// reported to the server via `ServerboundPlayerAbilities`.
    pub abilities_dirty: bool,
    pub eye_height: f32,
    pub prev_eye_height: f32,
    pub walk_dist: f32,
    pub prev_walk_dist: f32,
    pub bob: f32,
    pub prev_bob: f32,
    pub horizontal_collision: bool,
    /// Vanilla `Entity.minorHorizontalCollision`.
    pub minor_horizontal_collision: bool,
    /// Vanilla `Entity.mainSupportingBlockPos`.
    pub main_supporting_block_pos: Option<crate::position::BlockPos>,
    /// Vanilla `Entity.onGroundNoBlocks`.
    pub on_ground_no_blocks: bool,
    /// Vanilla `Entity.pistonDeltas`: this game tick's piston movement per
    /// axis, capped at 0.51.
    pub piston_deltas: [f64; 3],
    pub piston_deltas_tick: u64,
    /// Vanilla `zza`/`xxa`: the move input the last `aiStep` travelled with.
    pub move_forward: f32,
    pub move_strafe: f32,
    /// Not vanilla `isControlledCamera`: a spectator looks through a mob's
    /// eyes, and the keys don't move them.
    pub sees_through_other: bool,
    pub sprint_toggle_timer: u32,
    /// Last tick's input, as `LocalPlayer.aiStep` samples it.
    pub was_forward_pressed: bool,
    pub was_shift_pressed: bool,
    pub in_water: bool,
    /// The boat they sit in, which keeps them out of the water.
    pub boat: Option<crate::physics::boat::Hull>,
    /// Vanilla `getFluidHeight(WATER)`: water surface height above the feet.
    pub fluid_height: f64,
    /// Vanilla `isInLava`, and `getFluidHeight(LAVA)`.
    pub in_lava: bool,
    pub lava_height: f64,
    /// The dimension's `fast_lava` (the nether): lava pushes three times
    /// as hard there.
    pub fast_lava: bool,
    pub eyes_in_water: bool,
    /// The eyes are under lava (vanilla `FogType.LAVA` for the camera).
    pub eyes_in_lava: bool,
    /// Vanilla `LocalPlayer.wasUnderwater`, a tick behind eye contact.
    pub under_water: bool,
    /// The shared swimming flag.
    pub swimming: bool,
    /// The shared glowing flag.
    pub glowing: bool,
    /// The shared fire flag.
    pub on_fire: bool,
    /// The shared fall-flying flag (0x80): gliding, as the server says.
    pub fall_flying: bool,
    /// The shared invisible flag.
    pub invisible: bool,
    /// The physical SWIMMING pose, chosen by `Player.updatePlayerPose`.
    pub swimming_pose: bool,
    /// `Pose.FALL_FLYING` or `Pose.SPIN_ATTACK`: as low as swimming, but no
    /// crawl.
    pub flat_pose: bool,
    /// `LivingEntity.isAutoSpinAttack`, a flag the server sets.
    pub spinning: bool,
    /// Vanilla `autoSpinAttackTicks`: what is left of a Riptide launch.
    pub spin_ticks: u32,
    /// Vanilla `isInPowderSnow`: some of the player is in it, as of this
    /// tick, and `wasInPowderSnow` as of the one before.
    pub in_powder_snow: bool,
    pub was_in_powder_snow: bool,
    /// Where this tick's `Entity.move` set out to go, before anything was in
    /// its way.
    pub wanted_move: Option<glam::DVec3>,
    /// `LivingEntity.getScale` as of the last `refreshDimensions`.
    pub scale: f32,
    pub air_supply: i32,
    /// Vanilla LocalPlayer.portalEffectIntensity: drives the full-screen
    /// portal overlay while standing in a nether portal.
    pub portal_effect_intensity: f32,
    pub prev_portal_effect_intensity: f32,
    /// `Entity.portalCooldown`: for how many more ticks a portal does nothing
    /// to the player, who just came out of one.
    pub portal_cooldown: u32,
    /// `PortalProcessor.isInsidePortalThisTick`: the last tick ended in a
    /// nether portal that works.
    pub in_portal: bool,
    /// Vanilla LivingEntity SLEEPING_POS metadata: Some while in a bed.
    pub sleeping_pos: Option<crate::position::BlockPos>,
    /// Vanilla Player.sleepCounter: drives the sleep overlay fade.
    pub sleep_counter: u32,
    pub game_mode: u8,
    pub score: i32,
    pub entity_id: i32,
    pub experience_level: i32,
    pub experience_progress: f32,
    pub effects: crate::mob_effect::ActiveMobEffects,
    /// Vanilla `LocalPlayer.dropSpamThrottler`, gating creative drops.
    pub drop_spam: DropThrottle,
}

/// Vanilla `TickThrottler(20, 1280)`: each drop adds 20, each tick takes one
/// back, and drops stop while 1280 or more are owed.
#[derive(Default)]
pub struct DropThrottle {
    count: u32,
}

impl DropThrottle {
    pub fn tick(&mut self) {
        self.count = self.count.saturating_sub(1);
    }

    pub fn increment(&mut self) {
        self.count += 20;
    }

    /// Vanilla `LocalPlayer.canDropItems`.
    pub fn can_drop(&self) -> bool {
        self.count < 1280
    }
}

impl LocalPlayer {
    /// `Permissions.COMMANDS_ENTITY_SELECTORS`, which game masters have.
    pub fn may_use_selectors(&self) -> bool {
        self.permission_level >= 2
    }

    /// The player of a server joined just now (`handleLogin`).
    pub fn joining() -> Self {
        let look = LookDirection::new(-180.0, 0.0);
        Self {
            look_dir: look,
            prev_look_dir: look,
            ..Self::new()
        }
    }

    pub fn new() -> Self {
        Self {
            position: Position::default(),
            prev_position: Position::default(),
            velocity: Velocity::default(),
            look_dir: LookDirection::default(),
            prev_look_dir: LookDirection::default(),
            head_y_rot: 0.0,
            on_ground: false,
            fall_distance: 0.0,
            health: 20.0,
            death_time: 0,
            absorption: 0.0,
            max_health: 20.0,
            camera_distance: crate::renderer::camera::THIRD_PERSON_DISTANCE,
            attributes: AttributeMap::player(),
            hurt_time: 0,
            invulnerable_time: 0,
            ticks_frozen: 0,
            spinning_intensity: 0.0,
            prev_spinning_intensity: 0.0,
            hurt_dir: 0.0,
            flash_on_set_health: false,
            food: 20,
            armor: 0,
            saturation: 5.0,
            inventory: Inventory::new(),
            cooldowns: Default::default(),
            sprinting: false,
            crouching: false,
            elytra: crate::entity::ElytraAnim::default(),
            cape: crate::entity::CapeAnim::default(),
            fall_fly_ticks: 0,
            stuck_speed: glam::DVec3::ZERO,
            start_fall_flying: false,
            movement_crouching: false,
            permission_level: 0,
            flying: false,
            may_fly: false,
            fly_speed: 0.05,
            walk_speed: 0.1,
            jump_trigger_time: 0,
            no_jump_delay: 0,
            was_jump_pressed: false,
            jump_riding_ticks: 0,
            jump_riding_scale: 0.0,
            abilities_dirty: false,
            eye_height: STANDING_EYE_HEIGHT,
            prev_eye_height: STANDING_EYE_HEIGHT,
            walk_dist: 0.0,
            prev_walk_dist: 0.0,
            bob: 0.0,
            prev_bob: 0.0,
            horizontal_collision: false,
            minor_horizontal_collision: false,
            main_supporting_block_pos: None,
            on_ground_no_blocks: false,
            piston_deltas: [0.0; 3],
            piston_deltas_tick: 0,
            move_forward: 0.0,
            move_strafe: 0.0,
            sees_through_other: false,
            sprint_toggle_timer: 0,
            was_forward_pressed: false,
            was_shift_pressed: false,
            in_water: false,
            boat: None,
            fluid_height: 0.0,
            in_lava: false,
            lava_height: 0.0,
            fast_lava: false,
            eyes_in_water: false,
            eyes_in_lava: false,
            under_water: false,
            swimming: false,
            glowing: false,
            on_fire: false,
            fall_flying: false,
            invisible: false,
            swimming_pose: false,
            flat_pose: false,
            spinning: false,
            spin_ticks: 0,
            in_powder_snow: false,
            was_in_powder_snow: false,
            wanted_move: None,
            scale: 1.0,
            air_supply: MAX_AIR_SUPPLY,
            portal_effect_intensity: 0.0,
            prev_portal_effect_intensity: 0.0,
            portal_cooldown: 0,
            in_portal: false,
            sleeping_pos: None,
            sleep_counter: 0,
            game_mode: 0,
            score: 0,
            entity_id: -1,
            experience_level: 0,
            experience_progress: 0.0,
            effects: crate::mob_effect::ActiveMobEffects::default(),
            drop_spam: DropThrottle::default(),
        }
    }

    pub fn reset_death_time(&mut self) {
        self.death_time = 0;
    }

    /// ClientboundRespawn always constructs a fresh LocalPlayer. Keep bit 2
    /// then restores only synced entity data plus velocity/rotation; ordinary
    /// player state such as inventory, food and XP comes from fresh defaults
    /// until the server synchronizes it again.
    pub fn reset_for_respawn(&mut self, keep_entity_data: bool) {
        let kept_health = self.health;
        let kept_absorption = self.absorption;
        let kept_score = self.score;
        let kept_velocity = self.velocity;
        let kept_look = self.look_dir;
        let kept_sprinting = self.sprinting;
        let kept_swimming = self.swimming;
        let kept_crouching = self.crouching;
        let kept_swimming_pose = self.swimming_pose;
        let kept_air_supply = self.air_supply;
        let kept_sleeping_pos = self.sleeping_pos;

        self.death_time = 0;
        self.reset_hurt_state();
        self.effects = crate::mob_effect::ActiveMobEffects::default();
        self.inventory = Inventory::new();
        self.food = 20;
        self.armor = 0;
        self.saturation = 5.0;
        self.experience_level = 0;
        self.experience_progress = 0.0;
        self.flying = false;
        self.may_fly = false;
        self.fly_speed = 0.05;
        self.walk_speed = 0.1;
        self.jump_trigger_time = 0;
        self.no_jump_delay = 0;
        self.was_jump_pressed = false;
        self.jump_riding_ticks = 0;
        self.jump_riding_scale = 0.0;
        self.abilities_dirty = false;
        self.eye_height = STANDING_EYE_HEIGHT;
        self.prev_eye_height = STANDING_EYE_HEIGHT;
        self.walk_dist = 0.0;
        self.prev_walk_dist = 0.0;
        self.bob = 0.0;
        self.prev_bob = 0.0;
        self.horizontal_collision = false;
        self.minor_horizontal_collision = false;
        self.main_supporting_block_pos = None;
        self.on_ground_no_blocks = false;
        self.fall_distance = 0.0;
        self.sprint_toggle_timer = 0;
        self.was_forward_pressed = false;
        self.was_shift_pressed = false;
        self.movement_crouching = false;
        self.in_water = false;
        self.fluid_height = 0.0;
        self.eyes_in_water = false;
        self.under_water = false;
        self.swimming = false;
        self.swimming_pose = false;
        self.flat_pose = false;
        self.spinning = false;
        self.spin_ticks = 0;
        self.in_powder_snow = false;
        self.scale = 1.0;
        self.sleep_counter = 0;
        self.on_ground = false;
        (self.move_forward, self.move_strafe) = (0.0, 0.0);
        self.boat = None;
        (self.in_lava, self.eyes_in_lava, self.lava_height) = (false, false, 0.0);
        self.was_in_powder_snow = false;
        self.wanted_move = None;

        if keep_entity_data {
            // SynchedEntityData copied by vanilla includes these Pomme-modeled
            // values; movement and rotation are copied explicitly as well.
            self.health = kept_health;
            self.absorption = kept_absorption;
            self.score = kept_score;
            self.velocity = kept_velocity;
            self.look_dir = kept_look;
            self.prev_look_dir = kept_look;
            self.sprinting = kept_sprinting;
            self.swimming = kept_swimming;
            self.crouching = kept_crouching;
            self.swimming_pose = kept_swimming_pose;
            self.air_supply = kept_air_supply;
            self.sleeping_pos = kept_sleeping_pos;
        } else {
            self.health = 20.0;
            self.absorption = 0.0;
            self.score = 0;
            self.velocity = Velocity::default();
            self.look_dir = LookDirection::new(-180.0, 0.0);
            self.prev_look_dir = self.look_dir;
            self.sync_shared_flags(0);
            self.crouching = false;
            self.air_supply = MAX_AIR_SUPPLY;
            self.sleeping_pos = None;
        }
    }

    /// The shared entity flags (bit 0 on fire, bit 3 sprinting, bit 4
    /// swimming, bit 5 invisible, bit 6 glowing) the server sets on the local
    /// player.
    pub fn sync_shared_flags(&mut self, flags: u8) {
        self.on_fire = crate::entity::shared_flags_on_fire(flags);
        self.fall_flying = flags & 0x80 != 0;
        self.sprinting = flags & 0x08 != 0;
        self.swimming = flags & 0x10 != 0;
        self.glowing = crate::entity::shared_flags_glowing(flags);
        self.invisible = crate::entity::shared_flags_invisible(flags);
    }

    /// The pose the server has the player in (`Entity.DATA_POSE`), which they
    /// keep to the end of their next tick (`Player.updatePlayerPose`). It comes
    /// late, so they may crawl that tick though they already walk again.
    pub fn sync_pose(&mut self, pose: u32) {
        self.swimming_pose = pose == 3;
        // Gliding and the riptide's spin.
        self.flat_pose = matches!(pose, 1 | 4);
        self.crouching = pose == 5;
    }

    /// Vanilla `LivingEntity.setSprinting`: the flag, and the speed that goes
    /// with it. The server's flag alone (`sync_shared_flags`) changes no
    /// speed, and its attribute snapshot may take the speed away again.
    pub fn set_sprinting(&mut self, sprinting: bool) {
        self.sprinting = sprinting;
        self.attributes.set_modifier(
            AttributeKind::MovementSpeed,
            AttributeModifier {
                id: "minecraft:sprinting".into(),
                amount: SPRINT_SPEED_MODIFIER,
                operation: AttributeModifierOperation::MultipliedTotal,
            },
            sprinting,
        );
    }

    pub fn snapshot_render_state(&mut self) {
        self.prev_position = self.position;
        self.prev_look_dir = self.look_dir;
        self.prev_eye_height = self.eye_height;
    }

    pub fn tick_death(&mut self) {
        self.death_time = (self.death_time + 1).min(20);
    }

    pub fn death_animation_finished(&self) -> bool {
        self.death_time >= 20
    }

    pub fn apply_server_health(&mut self, health: f32) {
        if self.flash_on_set_health && health < self.health {
            self.mark_hurt();
        }
        self.health = health;
        self.flash_on_set_health = true;
    }

    pub fn mark_hurt(&mut self) {
        self.hurt_time = HURT_DURATION;
        self.invulnerable_time = 20;
    }

    /// Vanilla `isFullyFrozen`.
    pub fn fully_frozen(&self) -> bool {
        self.ticks_frozen >= FREEZE_TICKS
    }

    pub fn animate_hurt(&mut self, yaw: f32) {
        self.mark_hurt();
        self.hurt_dir = yaw;
    }

    pub fn tick_hurt(&mut self) {
        if self.hurt_time > 0 {
            self.hurt_time -= 1;
        }
        self.invulnerable_time = self.invulnerable_time.saturating_sub(1);
    }

    /// Login and respawn build a fresh vanilla `LocalPlayer`, so hurt state
    /// does not survive a life.
    pub fn reset_hurt_state(&mut self) {
        self.hurt_time = 0;
        self.invulnerable_time = 0;
        self.ticks_frozen = 0;
        self.hurt_dir = 0.0;
        self.flash_on_set_health = false;
    }

    /// `Player.isAffectedByFluids`.
    pub fn is_affected_by_fluids(&self) -> bool {
        !self.flying
    }

    /// `LivingEntity.refreshDirtyAttributes`, for the size: the end of a tick
    /// takes on a new `scale` attribute.
    pub fn refresh_scale(&mut self) {
        self.scale = self
            .attributes
            .value(crate::attribute::AttributeKind::Scale)
            .unwrap_or(1.0) as f32;
    }

    /// `EntityDimensions.scale` on one of a pose's sizes.
    pub fn scaled(&self, size: f64) -> f64 {
        f64::from(size as f32 * self.scale)
    }

    /// Half the player's width; asleep it is 0.2 wide whatever the scale.
    pub fn half_width(&self) -> f64 {
        if self.is_sleeping() {
            f64::from(0.2_f32 / 2.0)
        } else {
            f64::from(0.6_f32 * self.scale / 2.0)
        }
    }

    pub fn height(&self) -> f64 {
        if self.is_sleeping() {
            return f64::from(0.2_f32);
        }
        self.scaled(self.pose_height())
    }

    fn pose_height(&self) -> f64 {
        if self.swimming_pose || self.flat_pose {
            SWIMMING_HEIGHT
        } else if self.crouching {
            CROUCH_HEIGHT
        } else {
            STANDING_HEIGHT
        }
    }

    /// `Entity.startRiding`: the player stands up in whatever they board, room
    /// for it or not.
    pub fn stand_up(&mut self) {
        self.swimming_pose = false;
        self.flat_pose = false;
        self.crouching = false;
    }

    pub fn bounding_box(&self) -> Aabb {
        Aabb::from_center(self.position.into(), self.half_width(), self.height() / 2.0)
    }

    pub fn target_eye_height(&self) -> f32 {
        if self.is_sleeping() {
            return SLEEPING_EYE_HEIGHT;
        }
        let eye_height = if self.swimming_pose || self.flat_pose {
            SWIMMING_EYE_HEIGHT
        } else if self.crouching {
            CROUCH_EYE_HEIGHT
        } else {
            STANDING_EYE_HEIGHT
        };
        eye_height * self.scale
    }

    /// `Entity.getFluidJumpThreshold`: how deep a fluid must be to swim up in
    /// rather than jump out of.
    pub fn fluid_jump_threshold(&self) -> f64 {
        if f64::from(self.target_eye_height()) < 0.4 {
            0.0
        } else {
            0.4
        }
    }

    pub fn tick_eye_height(&mut self) {
        self.prev_eye_height = self.eye_height;
        self.eye_height += (self.target_eye_height() - self.eye_height) * 0.5;
    }

    /// Accumulates walk distance and a smoothed bob amplitude for view bobbing,
    /// mirroring vanilla `AbstractClientPlayer.updateBob`.
    pub fn tick_bob(&mut self, dx: f64, dz: f64, dead: bool) {
        self.prev_walk_dist = self.walk_dist;
        // Vanilla LocalPlayer.move: addWalkedDistance(len * 0.6).
        self.walk_dist += dvec2(dx, dz).length() as f32 * 0.6;
        // updateBob's target is horizontal speed, not the walk delta.
        let target = if !dead && self.on_ground && !self.swimming {
            (dvec2(self.velocity.x, self.velocity.z).length() as f32).min(0.1)
        } else {
            0.0
        };
        self.prev_bob = self.bob;
        self.bob += (target - self.bob) * 0.4;
    }

    pub fn prev_eye_pos(&self) -> Position {
        self.prev_position + dvec3(0.0, f64::from(self.prev_eye_height), 0.0)
    }

    /// Vanilla `Entity.getEyePosition`, where the crosshair's ray starts: the
    /// pose's own eye height, which the camera only eases toward.
    pub fn aim_pos(&self) -> Position {
        self.position + dvec3(0.0, f64::from(self.target_eye_height()), 0.0)
    }

    pub fn eye_pos(&self) -> Position {
        self.position + dvec3(0.0, f64::from(self.eye_height), 0.0)
    }

    /// `Entity.getHeadLookAngle`'s way: that of a weapon with an
    /// `attack_range`.
    pub fn head_dir(&self) -> LookDirection {
        LookDirection::new(self.head_y_rot, self.look_dir.x_rot_deg())
    }

    /// `Entity.getViewVector`'s way at the end of a tick, the crosshair's:
    /// up to 26.2 a rider's follows their head (`LocalPlayer.getViewYRot`), a
    /// tick behind the mouse.
    pub fn view_dir(&self, rides: bool, protocol: i32) -> LookDirection {
        if rides && protocol < PROTOCOL_26_3 {
            self.head_dir()
        } else {
            self.look_dir
        }
    }

    // TODO: OXYGEN_BONUS attribute - chance to skip air loss per tick
    pub fn tick_air_supply(&mut self) {
        if self.eyes_in_water {
            self.air_supply -= 1;
            if self.air_supply <= DROWN_DAMAGE_THRESHOLD {
                self.air_supply = 0;
                self.health = (self.health - DROWN_DAMAGE).max(0.0);
            }
        } else if self.air_supply < MAX_AIR_SUPPLY {
            self.air_supply = (self.air_supply + AIR_RECOVERY_RATE).min(MAX_AIR_SUPPLY);
        }
    }

    pub fn update_water_state(
        &mut self,
        chunks: &crate::world::chunk::ChunkStore,
        block_state_table: BlockStateTable,
        is_passenger: bool,
    ) {
        self.refresh_water_interaction(chunks, block_state_table, false);
        self.update_swimming_state(chunks, block_state_table, is_passenger);
    }

    /// Vanilla `EntityFluidInteraction`'s tracker for one fluid: how high
    /// it stands over the feet, and its current's push on the player (which
    /// averages the currents it touches, and spares a flying player), scaled
    /// by `push`. The scan covers the box deflated by 0.001; a block's column
    /// is `amount / 9` of a block, or a full one with more on top.
    fn fluid_contact(
        &self,
        chunks: &crate::world::chunk::ChunkStore,
        block_state_table: BlockStateTable,
        kind: FluidKind,
        push: f64,
    ) -> (f64, glam::DVec3) {
        let half_w = self.half_width();
        let height = self.height();
        const MARGIN: f64 = 0.001;
        let feet_y = self.position.y;
        let mut bottom = feet_y + MARGIN;
        if let Some(boat) = self.boat {
            let within = self.bounding_box().deflate(MARGIN);
            let protocol = crate::version::session_protocol();
            match boat.wet_from(&within, kind, protocol) {
                Some(wet_from) => bottom = wet_from,
                None => return (0.0, glam::DVec3::ZERO),
            }
        }
        // Before 26.1 (`Entity.updateFluidHeightAndDoFluidPushing`) the depth
        // counted from the deflated box, from then on from the feet.
        let before_26 = crate::version::session_protocol() < 775;
        let depth_from = if before_26 { feet_y + MARGIN } else { feet_y };
        let least_current = if before_26 {
            0.0
        } else {
            f64::from(1.0e-5_f32)
        };
        let x0 = (self.position.x - half_w + MARGIN).floor() as i32;
        let x1 = (self.position.x + half_w - MARGIN).ceil() as i32 - 1;
        let y0 = bottom.floor() as i32;
        let y1 = (feet_y + height - MARGIN).ceil() as i32 - 1;
        let z0 = (self.position.z - half_w + MARGIN).floor() as i32;
        let z1 = (self.position.z + half_w - MARGIN).ceil() as i32 - 1;

        let fluid_at = |x, y, z| {
            block_state_table
                .block_state_data(chunks.get_block_state(x, y, z))
                .fluid()
        };
        let mut fluid_height = 0.0f64;
        let mut accumulated_current = glam::DVec3::ZERO;
        let mut current_count = 0_u32;
        for bx in x0..=x1 {
            for by in y0..=y1 {
                for bz in z0..=z1 {
                    let f = fluid_at(bx, by, bz);
                    if f.kind != kind {
                        continue;
                    }
                    let block_height = if fluid_at(bx, by + 1, bz).kind == kind {
                        1.0
                    } else {
                        f.amount as f32 / 9.0
                    };
                    let fluid_top = if before_26 {
                        f64::from(by as f32 + block_height)
                    } else {
                        f64::from(by) + f64::from(block_height)
                    };
                    if fluid_top < bottom {
                        continue;
                    }
                    fluid_height = fluid_height.max(fluid_top - depth_from);
                    if self.flying {
                        continue;
                    }
                    // Shallow contact scales the flow by the height so far.
                    let mut flow = fluid_flow_at(
                        |x, y, z| chunks.get_block_state(x, y, z),
                        block_state_table,
                        bx,
                        by,
                        bz,
                        f,
                    );
                    if fluid_height < 0.4 {
                        flow *= fluid_height;
                    }
                    accumulated_current += flow;
                    current_count += 1;
                }
            }
        }
        let mut impulse = glam::DVec3::ZERO;
        let current = accumulated_current.length_squared();
        if current > 0.0 && current >= least_current {
            impulse = accumulated_current * (1.0 / f64::from(current_count)) * push;
            if self.velocity.x.abs() < 0.003
                && self.velocity.z.abs() < 0.003
                && impulse.length() < 0.004_500_000_000_000_000_5
            {
                impulse = vanilla_vec3_normalize(impulse) * 0.004_500_000_000_000_000_5;
            }
        }
        (fluid_height, impulse)
    }

    /// Vanilla `Entity.updateFluidInteraction`, which
    /// `LivingEntity.checkFallDamage` repeats mid-move.
    pub(crate) fn refresh_water_interaction(
        &mut self,
        chunks: &crate::world::chunk::ChunkStore,
        block_state_table: BlockStateTable,
        mid_move: bool,
    ) {
        let eyes_dry = self.boat.is_some_and(|boat| {
            let eye_y = self.position.y + f64::from(self.target_eye_height());
            boat.covers_eyes(eye_y, crate::version::session_protocol())
        });
        let (fluid_height, push) =
            self.fluid_contact(chunks, block_state_table, FluidKind::Water, 0.014);
        *self.velocity += push;
        self.fluid_height = fluid_height;
        // Vanilla `wasTouchingWater` is exactly "fluid height > 0".
        self.in_water = fluid_height > 0.0;
        if self.in_water {
            // `Entity.updateFluidInteraction` resets fall distance.
            self.fall_distance = 0.0;
        }
        // Before 26.1 a move looks again for water alone
        // (`updateInWaterStateAndDoWaterCurrentPushing`).
        if mid_move && crate::version::session_protocol() < 775 {
            return;
        }
        // Lava's push is a sixth of water's, or half of it where the
        // dimension's lava is fast.
        let (lava_height, push) = self.fluid_contact(
            chunks,
            block_state_table,
            FluidKind::Lava,
            if self.fast_lava {
                0.007
            } else {
                0.002_333_333_333_333_333_5
            },
        );
        *self.velocity += push;
        self.lava_height = lava_height;
        self.in_lava = lava_height > 0.0;

        let eye_y = self.position.y + f64::from(self.target_eye_height());
        let x = self.position.x.floor() as i32;
        let z = self.position.z.floor() as i32;
        let block = |y| block_state_table.block_state_data(chunks.get_block_state(x, y, z));
        let eyes_in = |kind| {
            eyes_in_fluid(
                |y| block(y).fluid(),
                |y| block(y + 1).is_full_face_sturdy(Direction::Down) == Some(true),
                kind,
                eye_y,
                crate::version::session_protocol(),
            )
        };
        self.eyes_in_water = eyes_in(FluidKind::Water);
        self.eyes_in_lava = eyes_in(FluidKind::Lava);
        if eyes_dry {
            self.eyes_in_water = false;
            self.eyes_in_lava = false;
        }
    }

    fn update_swimming_state(
        &mut self,
        chunks: &crate::world::chunk::ChunkStore,
        block_state_table: BlockStateTable,
        is_passenger: bool,
    ) {
        // `Entity.updateSwimming`: starts with eyes and feet in water, latches
        // until sprint or water ends, and clears while riding.
        self.swimming = if self.flying || is_passenger {
            false
        } else if self.swimming {
            self.sprinting && self.in_water
        } else {
            let feet_state = chunks.get_block_state(
                self.position.x.floor() as i32,
                self.position.y.floor() as i32,
                self.position.z.floor() as i32,
            );
            self.sprinting
                && self.under_water
                && self.in_water
                && is_water_block(feet_state, block_state_table)
        };
    }

    /// Vanilla Entity.checkInsideBlocks: a nether portal counts as entered when
    /// the bounding box deflated by the widened float `1.0E-5f` overlaps its
    /// (full) block cell.
    pub fn is_inside_nether_portal(
        &self,
        chunks: &crate::world::chunk::ChunkStore,
        block_state_table: BlockStateTable,
    ) -> bool {
        let half_w = self.half_width();
        let x0 = (self.position.x - half_w + INSIDE_BLOCK_MARGIN).floor() as i32;
        let x1 = (self.position.x + half_w - INSIDE_BLOCK_MARGIN).ceil() as i32 - 1;
        let y0 = (self.position.y + INSIDE_BLOCK_MARGIN).floor() as i32;
        let y1 = (self.position.y + self.height() - INSIDE_BLOCK_MARGIN).ceil() as i32 - 1;
        let z0 = (self.position.z - half_w + INSIDE_BLOCK_MARGIN).floor() as i32;
        let z1 = (self.position.z + half_w - INSIDE_BLOCK_MARGIN).ceil() as i32 - 1;

        for bx in x0..=x1 {
            for by in y0..=y1 {
                for bz in z0..=z1 {
                    if block_state_table
                        .block_state_data(chunks.get_block_state(bx, by, bz))
                        .id()
                        == "nether_portal"
                    {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// `Entity.processPortalCooldown`, then `Entity.setAsInsidePortal` when the
    /// tick ends in a nether portal: one the player just came through does
    /// nothing until they have been out of it for a while.
    pub fn tick_portal(&mut self, inside: bool) {
        // `Player.getDimensionChangingDelay`.
        const COOLDOWN: u32 = 10;
        self.portal_cooldown = self.portal_cooldown.saturating_sub(1);
        self.in_portal = inside && self.portal_cooldown == 0;
        if inside && !self.in_portal {
            self.portal_cooldown = COOLDOWN;
        }
    }

    /// Vanilla LocalPlayer.handlePortalTransitionEffect: the overlay ramps up
    /// over 80 ticks inside a portal and decays 4x as fast outside. Returns
    /// true when the rise starts from zero (vanilla plays PORTAL_TRIGGER).
    /// The screens a portal closes are `GameState::close_for_portal`'s.
    pub fn tick_portal_effect(&mut self, inside_portal: bool) -> bool {
        self.prev_portal_effect_intensity = self.portal_effect_intensity;
        let mut step = 0.0;
        let mut triggered = false;
        if inside_portal {
            triggered = self.portal_effect_intensity == 0.0;
            step = 0.0125;
        } else if self.portal_effect_intensity > 0.0 {
            step = -0.05;
        }
        self.portal_effect_intensity = (self.portal_effect_intensity + step).clamp(0.0, 1.0);
        triggered
    }

    /// Vanilla LivingEntity.isSleeping: getSleepingPos().isPresent().
    pub fn is_sleeping(&self) -> bool {
        self.sleeping_pos.is_some()
    }

    /// `LivingEntity.onSyncedDataUpdated(SLEEPING_POS)`: `setPosToBed` moves
    /// only the current position to where the player `lies_at`, so the camera
    /// lerps in. The sleep counter is left alone; only the server's
    /// `startSleepInBed` zeroes it.
    pub fn set_sleeping_pos(
        &mut self,
        pos: Option<crate::position::BlockPos>,
        lies_at: Option<Position>,
    ) {
        self.sleeping_pos = pos;
        if let Some(position) = lies_at {
            self.position = position;
        }
    }

    /// Reconfiguration replaces vanilla's LocalPlayer; the camera, and so the
    /// eye height, carries over.
    pub fn reset_sleep_for_level_teardown(&mut self) {
        self.sleeping_pos = None;
        self.sleep_counter = 0;
    }

    /// Vanilla Player.tick sleep-counter branch: ramps to 100 while sleeping,
    /// then runs 100..110 after waking and resets to 0.
    /// Vanilla `LocalPlayer.handleConfusionTransitionEffect`, outside a
    /// portal: Nausea winds the warp up over 150 ticks, and it unwinds in 20
    /// once Nausea has three seconds left.
    // TODO: the nether portal's own warp.
    pub fn tick_confusion(&mut self) {
        self.prev_spinning_intensity = self.spinning_intensity;
        let step = if self.effects.nausea_lasts(60) {
            1.0 / 150.0
        } else if self.spinning_intensity > 0.0 {
            -0.05
        } else {
            0.0
        };
        self.spinning_intensity = (self.spinning_intensity + step).clamp(0.0, 1.0);
    }

    pub fn tick_sleep(&mut self) {
        if self.is_sleeping() {
            self.sleep_counter = (self.sleep_counter + 1).min(100);
        } else if self.sleep_counter > 0 {
            self.sleep_counter += 1;
            if self.sleep_counter >= 110 {
                self.sleep_counter = 0;
            }
        }
    }

    /// Vanilla client stopSleepInBed(false, _): the counter jumps to 100 so
    /// the fade-out runs from full even on an early wake-up.
    pub fn wake_up(&mut self) {
        self.sleeping_pos = None;
        self.sleep_counter = 100;
    }
}

/// Vanilla `LivingEntity.tick`'s body turn and `tickHeadTurn`: the body
/// turns after the way it walked this tick (`dx`, `dz`; away from it when
/// walking backwards), or to the head mid-swing, three tenths of the way,
/// and never more than 50 degrees from the head (`head_y_rot`).
pub fn body_turn(body: f32, head_y_rot: f32, dx: f64, dz: f64, swinging: bool) -> f32 {
    use crate::entity::wrap_degrees;
    let mut target = body;
    if (dx * dx + dz * dz) as f32 > 0.002_500_000_2 {
        let walk = (dz.atan2(dx) as f32).to_degrees() - 90.0;
        let off = (wrap_degrees(head_y_rot) - walk).abs();
        target = if 95.0 < off && off < 265.0 {
            walk - 180.0
        } else {
            walk
        };
    }
    if swinging {
        target = head_y_rot;
    }
    let mut body = body + wrap_degrees(target - body) * 0.3;
    let lead = wrap_degrees(head_y_rot - body);
    if lead.abs() > 50.0 {
        body += lead - lead.signum() * 50.0;
    }
    body
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_portal_waits_until_the_player_has_left_it() {
        use super::LocalPlayer;
        let mut player = LocalPlayer::new();
        // Just through one, with the server's cooldown.
        player.portal_cooldown = 10;
        for _ in 0..50 {
            player.tick_portal(true);
            assert!(!player.in_portal);
        }
        for _ in 0..9 {
            player.tick_portal(false);
        }
        player.tick_portal(true);
        assert!(player.in_portal, "ten ticks after the last one in it");
        player.tick_portal(false);
        assert!(!player.in_portal);
    }

    #[test]
    fn the_body_turns_after_the_walk_within_50_degrees_of_the_head() {
        use super::body_turn;
        // Standing still with the head turned 90: dragged to 50 behind it.
        assert!((body_turn(0.0, 90.0, 0.0, 0.0, false) - 40.0).abs() < 1.0e-4);
        // Walking south (+z, yaw 0) facing south: eases three tenths of the
        // way from 20 to 0.
        assert!((body_turn(20.0, 0.0, 0.0, 0.2, false) - 14.0).abs() < 1.0e-4);
        // Walking backwards (north) while facing south: still faces south.
        assert!(body_turn(10.0, 0.0, 0.0, -0.2, false).abs() < 7.0 + 1.0e-4);
        // Mid-swing it turns toward the head.
        assert!((body_turn(0.0, 30.0, 0.0, 0.0, true) - 9.0).abs() < 1.0e-4);
    }

    use super::*;

    #[test]
    fn local_player_is_removed_at_vanilla_death_tick() {
        let mut player = LocalPlayer::new();
        player.death_time = 18;

        player.tick_death();
        assert_eq!(player.death_time, 19);
        assert!(
            !player.death_animation_finished(),
            "vanilla keeps the local player renderable through death tick 19"
        );

        player.tick_death();
        assert_eq!(player.death_time, 20);
        assert!(
            player.death_animation_finished(),
            "vanilla removes LocalPlayer exactly when deathTime reaches 20"
        );

        player.tick_death();
        assert_eq!(
            player.death_time, 20,
            "removed local players no longer advance their death clock"
        );
    }

    #[test]
    fn death_respawn_resets_local_corpse_state() {
        let mut player = LocalPlayer::new();
        player.death_time = 20;
        player.max_health = 40.0;
        player.health = 0.0;
        player.score = 42;
        player.experience_level = 17;
        player.experience_progress = 0.75;
        player.inventory.set_slot(
            crate::player::inventory::HOTBAR_START,
            azalea_inventory::ItemStack::Present(azalea_inventory::ItemStackData::new(
                azalea_registry::builtin::ItemKind::Stone,
                4,
            )),
        );
        player.food = 3;
        player.saturation = 0.0;
        player.velocity = Velocity::new(0.3, -0.4, 0.2);
        player.sprinting = true;
        player.crouching = true;
        player.swimming_pose = true;
        player.flying = true;
        player.eye_height = CROUCH_EYE_HEIGHT;
        player.prev_eye_height = CROUCH_EYE_HEIGHT;
        player.walk_dist = 5.0;
        player.prev_walk_dist = 4.5;
        player.bob = 0.08;
        player.prev_bob = 0.04;
        player.in_water = true;
        player.fluid_height = 0.8;
        player.eyes_in_water = true;
        player.swimming = true;
        player.air_supply = 12;
        player.sleeping_pos = Some(crate::position::BlockPos::new(1, 64, 1));
        player.sleep_counter = 100;

        player.reset_for_respawn(false);

        assert_eq!(player.death_time, 0);
        assert_eq!(
            player.health, 20.0,
            "fresh LocalPlayer health is initialized before kept attributes are copied"
        );
        assert_eq!(player.score, 0);
        assert_eq!(player.experience_level, 0);
        assert_eq!(player.experience_progress, 0.0);
        assert!(matches!(
            player
                .inventory
                .slot(crate::player::inventory::HOTBAR_START),
            azalea_inventory::ItemStack::Empty
        ));
        assert_eq!(player.food, 20);
        assert_eq!(player.saturation, 5.0);
        assert_eq!(player.velocity, Velocity::default());
        assert!(!player.sprinting);
        assert!(!player.crouching);
        assert!(!player.flying);
        assert_eq!(player.eye_height, STANDING_EYE_HEIGHT);
        assert_eq!(player.prev_eye_height, STANDING_EYE_HEIGHT);
        assert_eq!(player.walk_dist, 0.0);
        assert_eq!(player.prev_walk_dist, 0.0);
        assert_eq!(player.bob, 0.0);
        assert_eq!(player.prev_bob, 0.0);
        assert!(!player.in_water);
        assert_eq!(player.fluid_height, 0.0);
        assert!(!player.eyes_in_water);
        assert!(!player.swimming);
        assert!(!player.swimming_pose);
        assert_eq!(player.air_supply, MAX_AIR_SUPPLY);
        assert!(player.sleeping_pos.is_none());
        assert_eq!(player.sleep_counter, 0);
    }

    /// The server's pose stands until the next tick finds the player's own:
    /// theirs is late, so whoever just got up may crawl a tick.
    #[test]
    fn the_servers_pose_is_worn() {
        let mut player = LocalPlayer::new();
        let worn =
            |player: &LocalPlayer| (player.swimming_pose, player.flat_pose, player.crouching);
        for (pose, expected) in [
            (3, (true, false, false)),
            (1, (false, true, false)),
            (4, (false, true, false)),
            (5, (false, false, true)),
            (0, (false, false, false)),
        ] {
            player.sync_pose(pose);
            assert_eq!(worn(&player), expected, "pose {pose}");
        }
    }

    /// The new player of another level holds no keys yet, so a mount taken
    /// along isn't driven by the old one's.
    #[test]
    fn a_respawn_lets_go_of_the_keys() {
        let mut player = LocalPlayer::new();
        (player.move_forward, player.move_strafe) = (1.0, -1.0);
        player.reset_for_respawn(true);
        assert_eq!((player.move_forward, player.move_strafe), (0.0, 0.0));
    }

    #[test]
    fn keep_entity_data_respawn_preserves_only_synced_player_state() {
        let mut player = LocalPlayer::new();
        player.health = 7.0;
        player.absorption = 3.0;
        player.score = 42;
        player.velocity = Velocity::new(0.3, -0.4, 0.2);
        player.look_dir = LookDirection::new(35.0, -12.0);
        player.sprinting = true;
        player.swimming = true;
        player.crouching = true;
        player.swimming_pose = true;
        player.air_supply = 87;
        player.sleeping_pos = Some(crate::position::BlockPos::new(1, 64, 1));
        player.food = 4;
        player.experience_level = 17;
        player.experience_progress = 0.75;
        player.inventory.set_slot(
            crate::player::inventory::HOTBAR_START,
            azalea_inventory::ItemStack::Present(azalea_inventory::ItemStackData::new(
                azalea_registry::builtin::ItemKind::Stone,
                4,
            )),
        );
        player.flying = true;
        player.in_water = true;

        player.reset_for_respawn(true);

        assert_eq!(player.health, 7.0);
        assert_eq!(player.absorption, 3.0);
        assert_eq!(player.score, 42);
        assert_eq!(player.velocity, Velocity::new(0.3, -0.4, 0.2));
        assert_eq!(player.look_dir, LookDirection::new(35.0, -12.0));
        assert!(player.sprinting);
        assert!(player.swimming);
        assert!(player.crouching);
        assert!(player.swimming_pose);
        assert_eq!(player.air_supply, 87);
        assert_eq!(
            player.sleeping_pos,
            Some(crate::position::BlockPos::new(1, 64, 1))
        );
        assert_eq!(player.food, 20);
        assert_eq!(player.experience_level, 0);
        assert_eq!(player.experience_progress, 0.0);
        assert!(matches!(
            player
                .inventory
                .slot(crate::player::inventory::HOTBAR_START),
            azalea_inventory::ItemStack::Empty
        ));
        assert!(!player.flying);
        assert!(!player.in_water);
    }

    #[test]
    fn dead_bob_advances_previous_state_and_decays() {
        let mut player = LocalPlayer::new();
        player.walk_dist = 3.25;
        player.prev_walk_dist = 2.75;
        player.bob = 0.1;
        player.prev_bob = 0.04;
        player.velocity = crate::entity::components::Velocity::new(0.2, 0.0, 0.0);
        player.on_ground = true;

        player.tick_bob(0.0, 0.0, true);

        assert_eq!(
            player.prev_walk_dist, 3.25,
            "dead ticks must advance the walk interpolation endpoint"
        );
        assert_eq!(
            player.walk_dist, 3.25,
            "dead ticks must not add walked distance"
        );
        assert_eq!(
            player.prev_bob, 0.1,
            "dead ticks must advance the bob interpolation endpoint"
        );
        assert!(
            (player.bob - 0.06).abs() < 1e-6,
            "vanilla dead-player bob decays 40% toward zero per tick"
        );
    }

    #[test]
    fn sleeping_pos_moves_to_bed_and_keeps_the_fade_counter() {
        let mut player = LocalPlayer::new();
        let bed = crate::position::BlockPos::new(1, 64, 1);
        let on = |bed: crate::position::BlockPos| {
            let [x, y, z] = [bed.x, bed.y, bed.z].map(f64::from);
            Position::new(x + 0.5, y + 0.6875, z + 0.5)
        };

        player.position = Position::new(8.0, 70.0, -3.0);
        player.prev_position = Position::new(7.0, 70.0, -3.0);
        player.set_sleeping_pos(Some(bed), Some(on(bed)));
        assert_eq!(player.position, Position::new(1.5, 64.6875, 1.5));
        assert_eq!(
            player.prev_position,
            Position::new(7.0, 70.0, -3.0),
            "vanilla setPosToBed updates current position without rewriting old position"
        );
        for _ in 0..40 {
            player.tick_sleep();
        }
        assert_eq!(player.sleep_counter, 40);

        // Repeated synced data while already asleep must not restart the fade.
        player.set_sleeping_pos(Some(bed), Some(on(bed)));
        assert_eq!(player.sleep_counter, 40);

        // A changed SLEEPING_POS still has Vanilla's synced-data repositioning
        // semantics even without an intervening wake.
        let other_bed = crate::position::BlockPos::new(-4, 72, 9);
        player.set_sleeping_pos(Some(other_bed), Some(on(other_bed)));
        assert_eq!(player.sleep_counter, 40);
        assert_eq!(player.position, Position::new(-3.5, 72.6875, 9.5));

        player.wake_up();
        player.tick_sleep();
        assert_eq!(player.sleep_counter, 101);

        // Only the server zeroes the counter; back in bed mid-fade, the
        // client's `Player.tick` clamps it straight to fully dark.
        player.set_sleeping_pos(Some(bed), Some(on(bed)));
        player.tick_sleep();
        assert_eq!(player.sleep_counter, 100);
    }

    #[test]
    fn sleeping_eye_height_uses_vanilla_camera_smoothing_target() {
        let mut player = LocalPlayer::new();
        player.sleeping_pos = Some(crate::position::BlockPos::new(0, 64, 0));
        player.tick_eye_height();
        assert_eq!(player.prev_eye_height, STANDING_EYE_HEIGHT);
        assert!((player.eye_height - 0.91).abs() < 1e-6);

        player.sleeping_pos = None;
        player.tick_eye_height();
        assert!((player.prev_eye_height - 0.91).abs() < 1e-6);
        assert!((player.eye_height - 1.265).abs() < 1e-6);
    }

    #[test]
    fn reconfiguration_sleep_reset_keeps_the_camera_eye_height() {
        let mut player = LocalPlayer::new();
        player.sleeping_pos = Some(crate::position::BlockPos::new(1, 64, 1));
        player.sleep_counter = 87;
        player.eye_height = 0.3;
        player.reset_sleep_for_level_teardown();
        assert!(player.sleeping_pos.is_none());
        assert_eq!(player.sleep_counter, 0);
        assert_eq!(player.eye_height, 0.3);
    }

    /// The mouse doesn't turn the head before the next tick, and up to 26.2 a
    /// rider's crosshair is with it.
    #[test]
    fn a_riders_crosshair_follows_their_head() {
        let mut player = LocalPlayer::new();
        player.look_dir = LookDirection::new(35.0, -12.0);
        player.head_y_rot = 20.0;
        let head = LookDirection::new(20.0, -12.0);
        assert_eq!(player.head_dir(), head);
        assert_eq!(player.view_dir(true, PROTOCOL_26_3 - 1), head);
        assert_eq!(player.view_dir(true, PROTOCOL_26_3), player.look_dir);
        assert_eq!(player.view_dir(false, 774), player.look_dir);
    }

    #[test]
    fn snapshot_render_state_clears_stale_interpolation_endpoints() {
        let mut player = LocalPlayer::new();
        player.position = dvec3(10.0, 64.0, -3.0).into();
        player.prev_position = dvec3(9.5, 63.8, -3.0).into();
        player.look_dir = LookDirection::new(35.0, -12.0);
        player.prev_look_dir = LookDirection::new(5.0, 8.0);
        player.eye_height = 1.4;
        player.prev_eye_height = 1.62;

        player.snapshot_render_state();

        assert_eq!(
            player.prev_position, player.position,
            "position interpolation must not replay a prior tick"
        );
        assert_eq!(
            player.prev_look_dir, player.look_dir,
            "look interpolation must start from the current tick state"
        );
        assert_eq!(
            player.prev_eye_height, player.eye_height,
            "eye interpolation must not reuse stale state"
        );
    }

    #[test]
    fn shallow_water_contact_uses_actual_fluid_surface_height() {
        let chunks = crate::world::chunk::ChunkStore::with_origin_chunk();
        let shallow = BlockStateTable::native().find_state("water", &[("level", "7")]);
        chunks.set_block_state(8, 64, 8, shallow, BlockStateTable::native());

        let mut player = LocalPlayer::new();
        player.position = Position::new(8.5, 64.2, 8.5);
        player.update_water_state(&chunks, BlockStateTable::native(), false);
        assert!(
            !player.in_water,
            "level-7 water is only 1/9 block high; feet above its surface are not in water"
        );

        player.position = Position::new(8.5, 64.05, 8.5);
        player.update_water_state(&chunks, BlockStateTable::native(), false);
        assert!(
            player.in_water,
            "feet below the level-7 surface must still register water contact"
        );
    }

    #[test]
    fn eyes_count_as_under_water_by_version() {
        let water = |amount, falling| Fluid {
            kind: FluidKind::Water,
            amount,
            falling,
        };
        let none = Fluid {
            kind: FluidKind::Empty,
            amount: 0,
            falling: false,
        };
        // One source at 64 with air over it.
        let pool = |y| if y == 64 { water(8, false) } else { none };
        let open = |_| false;
        let eyes = |eye_y, protocol| eyes_in_fluid(pool, open, FluidKind::Water, eye_y, protocol);
        for protocol in [774, 775, 776, 777] {
            assert!(eyes(64.5, protocol), "{protocol}");
            assert!(!eyes(64.95, protocol), "{protocol}");
            assert!(!eyes(65.0, protocol), "{protocol}");
            assert!(!eyes_in_fluid(pool, open, FluidKind::Lava, 64.5, protocol));
        }
        // Level with the surface: in it since 26.1.
        let surface = 64.0 + f64::from(8.0_f32 / 9.0);
        assert!(!eyes(f64::from(64.0_f32 + 8.0 / 9.0), 774));
        assert!(eyes(surface, 775));
        // Under a solid ceiling a source is full since 26.3; a flow never is.
        let roofed = |_| true;
        let under = |fluid: Fluid, protocol| {
            let pool = |y| if y == 64 { fluid } else { none };
            eyes_in_fluid(pool, roofed, FluidKind::Water, 64.95, protocol)
        };
        assert!(!under(water(8, false), 776));
        assert!(under(water(8, false), 777));
        assert!(!under(water(8, true), 777));
        assert!(!under(water(7, false), 777));
        // The top of a column's lower block is the bottom of the next.
        let column = |y| if y <= 64 { water(8, false) } else { none };
        assert!(eyes_in_fluid(column, open, FluidKind::Water, 64.0, 776));
    }

    #[test]
    fn passenger_state_clears_shared_swimming_flag() {
        let chunks = crate::world::chunk::ChunkStore::with_origin_chunk();
        let source = BlockStateTable::native().find_state("water", &[("level", "0")]);
        for y in 64..=66 {
            chunks.set_block_state(8, y, 8, source, BlockStateTable::native());
        }

        let mut unmounted = LocalPlayer::new();
        unmounted.position = Position::new(8.5, 64.0, 8.5);
        unmounted.sprinting = true;
        unmounted.swimming = true;
        unmounted.update_water_state(&chunks, BlockStateTable::native(), false);
        assert!(unmounted.swimming);

        let mut mounted = LocalPlayer::new();
        mounted.position = Position::new(8.5, 64.0, 8.5);
        mounted.sprinting = true;
        mounted.swimming = true;
        mounted.update_water_state(&chunks, BlockStateTable::native(), true);
        assert!(
            !mounted.swimming,
            "Entity.updateSwimming clears the shared swimming flag while passenger"
        );
    }

    #[test]
    fn water_flow_is_zero_across_equal_source_levels() {
        let chunks = crate::world::chunk::ChunkStore::with_origin_chunk();
        let source = BlockStateTable::native().find_state("water", &[("level", "0")]);
        for (x, z) in [(8, 8), (8, 7), (9, 8), (8, 9), (7, 8)] {
            chunks.set_block_state(x, 64, z, source, BlockStateTable::native());
        }

        let flow = water_flow_at(
            &chunks,
            BlockStateTable::native(),
            8,
            64,
            8,
            BlockStateTable::native().block_state_data(source).fluid(),
        );
        assert_eq!(flow, glam::DVec3::ZERO);
    }

    #[test]
    fn water_flow_points_toward_lower_neighbor() {
        let chunks = crate::world::chunk::ChunkStore::with_origin_chunk();
        let source = BlockStateTable::native().find_state("water", &[("level", "0")]);
        let lower = BlockStateTable::native().find_state("water", &[("level", "1")]);
        chunks.set_block_state(8, 64, 8, source, BlockStateTable::native());
        chunks.set_block_state(8, 64, 7, source, BlockStateTable::native());
        chunks.set_block_state(9, 64, 8, lower, BlockStateTable::native());
        chunks.set_block_state(8, 64, 9, source, BlockStateTable::native());
        chunks.set_block_state(7, 64, 8, source, BlockStateTable::native());

        let flow = water_flow_at(
            &chunks,
            BlockStateTable::native(),
            8,
            64,
            8,
            BlockStateTable::native().block_state_data(source).fluid(),
        );
        assert_eq!(flow, glam::DVec3::X);
    }

    #[test]
    fn falling_water_next_to_sturdy_wall_pulls_downward() {
        let chunks = crate::world::chunk::ChunkStore::with_origin_chunk();
        let falling = BlockStateTable::native().find_state("water", &[("level", "8")]);
        let stone = BlockStateTable::native().find_state("stone", &[]);
        chunks.set_block_state(8, 64, 8, falling, BlockStateTable::native());
        chunks.set_block_state(9, 64, 8, stone, BlockStateTable::native());

        let flow = water_flow_at(
            &chunks,
            BlockStateTable::native(),
            8,
            64,
            8,
            BlockStateTable::native().block_state_data(falling).fluid(),
        );
        assert_eq!(flow, glam::DVec3::NEG_Y);
    }

    #[test]
    fn local_shared_flags_can_clear_swimming_without_clearing_sprint() {
        let mut player = LocalPlayer::new();
        player.sprinting = true;
        player.swimming = true;

        player.sync_shared_flags(0x08);

        assert!(
            player.sprinting,
            "server shared flag bit 3 keeps sprinting set"
        );
        assert!(
            !player.swimming,
            "server shared flag bit 4 must clear the stale local swim latch"
        );
    }

    #[test]
    fn swimming_pose_uses_vanilla_dimensions_and_eye_height() {
        let mut player = LocalPlayer::new();
        player.position = Position::new(0.5, 64.0, 0.5);
        player.swimming_pose = true;
        player.crouching = false;

        assert_eq!(player.height(), SWIMMING_HEIGHT);
        assert_eq!(
            player.bounding_box().max.y - player.bounding_box().min.y,
            SWIMMING_HEIGHT
        );
        assert_eq!(player.target_eye_height(), SWIMMING_EYE_HEIGHT);
    }

    /// Boarding ends a swim or a crouch even where there is no room to stand,
    /// which would keep the pose as it was until they are off again.
    #[test]
    fn whoever_boards_something_stands_up() {
        let mut player = LocalPlayer::new();
        for pose in 0..3 {
            player.swimming_pose = pose == 0;
            player.flat_pose = pose == 1;
            player.crouching = pose == 2;
            player.stand_up();
            assert_eq!(player.height(), STANDING_HEIGHT);
        }
    }

    #[test]
    fn bounding_box_tracks_current_crouching_pose() {
        let mut player = LocalPlayer::new();
        player.position = Position::new(0.5, 0.0, 0.5);
        let ceiling = Aabb::new(dvec3(0.0, 1.6, 0.0), dvec3(1.0, 2.0, 1.0));

        player.crouching = false;
        assert!(player.bounding_box().intersects(&ceiling));

        player.crouching = true;
        assert!(!player.bounding_box().intersects(&ceiling));
        assert_eq!(player.bounding_box().max.y, CROUCH_HEIGHT);
    }

    #[test]
    fn hurt_state_matches_vanilla_duration_direction_and_expiry() {
        let mut player = LocalPlayer::new();

        player.apply_server_health(16.0);
        assert_eq!(
            player.hurt_time, 0,
            "first server health sync should not trigger hurt feedback"
        );
        player.apply_server_health(18.0);
        assert_eq!(
            player.hurt_time, 0,
            "health increases should not trigger hurt feedback"
        );
        player.apply_server_health(17.0);
        assert_eq!(
            player.hurt_time, HURT_DURATION,
            "later health decreases should trigger hurt feedback"
        );
        player.hurt_time = 0;

        player.mark_hurt();
        assert_eq!(
            player.hurt_time, HURT_DURATION,
            "damage should start the full hurt timer"
        );
        assert_eq!(
            player.hurt_dir, 0.0,
            "damage events alone must not invent a direction"
        );

        player.animate_hurt(-37.5);
        assert_eq!(
            player.hurt_time, HURT_DURATION,
            "hurt animation should refresh the timer"
        );
        assert_eq!(
            player.hurt_dir, -37.5,
            "hurt animation yaw should be preserved exactly"
        );

        for remaining in (0..HURT_DURATION).rev() {
            player.tick_hurt();
            assert_eq!(
                player.hurt_time, remaining,
                "hurt timer should decrement once per client tick"
            );
        }
        player.tick_hurt();
        assert_eq!(player.hurt_time, 0, "expired hurt timer must not underflow");
    }

    #[test]
    fn hurt_state_is_scoped_to_one_life() {
        let mut player = LocalPlayer::new();
        player.apply_server_health(20.0);
        player.animate_hurt(-37.5);

        player.reset_hurt_state();
        assert_eq!(
            player.hurt_time, 0,
            "a new life should clear the hurt timer"
        );
        assert_eq!(
            player.hurt_dir, 0.0,
            "a new life should clear the hurt direction"
        );

        player.apply_server_health(6.0);
        assert_eq!(
            player.hurt_time, 0,
            "the first health sync of a new life should not trigger hurt feedback"
        );
        player.apply_server_health(5.0);
        assert_eq!(
            player.hurt_time, HURT_DURATION,
            "later decreases in the new life should trigger hurt feedback"
        );
    }
}
