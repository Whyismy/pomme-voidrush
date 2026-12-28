//! The types of argument a command can have, and what each reads.

use pomme_protocol::codec::{DecodeResult, Reader as WireReader};

use super::reader::{JavaNumber, Read, Reader, SyntaxError, is_uuid, java_len};
use super::snbt::{self, Value};
use super::words::Words;
use super::{block_state, item, selector};

pub(super) const GAME_MODES: [&str; 4] = ["survival", "creative", "adventure", "spectator"];
pub(super) const COLORS: [&str; 16] = [
    "black",
    "dark_blue",
    "dark_green",
    "dark_aqua",
    "dark_red",
    "dark_purple",
    "gold",
    "gray",
    "dark_gray",
    "blue",
    "green",
    "aqua",
    "red",
    "light_purple",
    "yellow",
    "white",
];
pub(super) const OPERATIONS: [&str; 9] = ["=", "+=", "-=", "*=", "/=", "%=", "<", ">", "><"];
pub(super) const ANCHORS: [&str; 2] = ["eyes", "feet"];
pub(super) const MIRRORS: [&str; 3] = ["none", "left_right", "front_back"];
pub(super) const ROTATIONS: [&str; 4] = ["none", "clockwise_90", "180", "counterclockwise_90"];
pub(super) const SWINGS: [&str; 3] = ["none", "whack", "stab"];
pub(super) const HEIGHTMAPS: [&str; 4] = [
    "world_surface",
    "ocean_floor",
    "motion_blocking",
    "motion_blocking_no_leaves",
];
pub(super) const TIME_UNITS: [&str; 3] = ["d", "s", "t"];
pub(super) const PARTICLE: &str = "minecraft:particle_type";
/// The particles that can't do without options.
const NEEDY_PARTICLES: [&str; 19] = [
    "block",
    "block_marker",
    "block_crumble",
    "dust_pillar",
    "falling_dust",
    "geyser",
    "geyser_base",
    "geyser_plume",
    "geyser_poof",
    "dust",
    "dust_color_transition",
    "entity_effect",
    "tinted_leaves",
    "flash",
    "sculk_charge",
    "item",
    "vibration",
    "trail",
    "shriek",
];
const CRITERIA: [&str; 9] = [
    "air",
    "armor",
    "deathCount",
    "dummy",
    "food",
    "health",
    "level",
    "playerKillCount",
    "totalKillCount",
];

/// The longest a message can be.
const MESSAGE_LENGTH: usize = 256;

pub(super) struct Bounds<T> {
    least: T,
    most: T,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Text {
    Word,
    Quotable,
    Greedy,
}

/// The type of an argument, with its properties.
pub(super) enum Parser {
    Bool,
    Float(Bounds<f32>),
    Double(Bounds<f64>),
    Integer(Bounds<i32>),
    Long(Bounds<i64>),
    String(Text),
    Entity {
        is_single: bool,
        is_player: bool,
    },
    GameProfile,
    BlockPos,
    ColumnPos,
    Vec3,
    Vec2,
    Rotation,
    Angle,
    BlockState,
    BlockPredicate,
    ItemStack,
    ItemPredicate,
    TeamColor,
    HexColor,
    Component,
    Style,
    Message,
    NbtCompound,
    NbtTag,
    NbtPath,
    Objective,
    ObjectiveCriteria,
    Operation,
    Particle,
    ScoreboardSlot,
    ScoreHolder {
        is_single: bool,
    },
    Swizzle,
    Team,
    ItemSlot,
    ItemSlots,
    SlotSource,
    Identifier,
    Function,
    EntityAnchor,
    IntRange,
    FloatRange,
    Dimension,
    GameMode,
    Time {
        least: i32,
    },
    TemplateMirror,
    TemplateRotation,
    Heightmap,
    SwingAnimation,
    Uuid,
    /// An entry of the registry.
    Resource(String),
    ResourceKey(String),
    ResourceOrTag(String),
    ResourceOrTagKey(String),
    /// Those of the registry's entries that fit a pattern.
    ResourceSelector(String),
    /// An entry of the registry, or one written out.
    IdOrInline(&'static str),
}

fn bounds<'a, T: JavaNumber>(
    wire: &mut WireReader<'a>,
    read: impl Fn(&mut WireReader<'a>) -> DecodeResult<T>,
) -> DecodeResult<Bounds<T>> {
    let flags = wire.u8()?;
    let mut bound = |bit: u8, none: T| {
        if flags & bit != 0 {
            read(wire)
        } else {
            Ok(none)
        }
    };
    Ok(Bounds {
        least: bound(1, T::LOWEST)?,
        most: bound(2, T::HIGHEST)?,
    })
}

impl Parser {
    /// `ArgumentTypeInfo.deserializeFromNetwork` of the type called `name`,
    /// `None` if there is none.
    pub(super) fn decode(name: &str, wire: &mut WireReader<'_>) -> DecodeResult<Option<Self>> {
        const REGISTRY_NAME: usize = 32767;
        let mut registry = || Ok(wire.utf(REGISTRY_NAME)?.to_owned());
        Ok(Some(match name {
            "resource" => Self::Resource(registry()?),
            "resource_key" => Self::ResourceKey(registry()?),
            "resource_or_tag" => Self::ResourceOrTag(registry()?),
            "resource_or_tag_key" => Self::ResourceOrTagKey(registry()?),
            "resource_selector" => Self::ResourceSelector(registry()?),
            "brigadier:bool" => Self::Bool,
            "brigadier:float" => Self::Float(bounds(wire, WireReader::f32)?),
            "brigadier:double" => Self::Double(bounds(wire, WireReader::f64)?),
            "brigadier:integer" => Self::Integer(bounds(wire, WireReader::i32)?),
            "brigadier:long" => Self::Long(bounds(wire, WireReader::i64)?),
            "brigadier:string" => Self::String(match wire.varint()? {
                0 => Text::Word,
                1 => Text::Quotable,
                2 => Text::Greedy,
                _ => return Err(wire.error("string type")),
            }),
            "entity" => {
                let flags = wire.u8()?;
                Self::Entity {
                    is_single: flags & 1 != 0,
                    is_player: flags & 2 != 0,
                }
            }
            "score_holder" => Self::ScoreHolder {
                is_single: wire.u8()? & 1 == 0,
            },
            "time" => Self::Time { least: wire.i32()? },
            "game_profile" => Self::GameProfile,
            "block_pos" => Self::BlockPos,
            "column_pos" => Self::ColumnPos,
            "vec3" => Self::Vec3,
            "vec2" => Self::Vec2,
            "rotation" => Self::Rotation,
            "angle" => Self::Angle,
            "block_state" => Self::BlockState,
            "block_predicate" => Self::BlockPredicate,
            "item_stack" => Self::ItemStack,
            "item_predicate" => Self::ItemPredicate,
            "color" | "team_color" => Self::TeamColor,
            "hex_color" => Self::HexColor,
            "component" => Self::Component,
            "style" => Self::Style,
            "message" => Self::Message,
            "nbt_compound_tag" => Self::NbtCompound,
            "nbt_tag" => Self::NbtTag,
            "nbt_path" => Self::NbtPath,
            "objective" => Self::Objective,
            "objective_criteria" => Self::ObjectiveCriteria,
            "operation" => Self::Operation,
            "particle" => Self::Particle,
            "scoreboard_slot" => Self::ScoreboardSlot,
            "swizzle" => Self::Swizzle,
            "team" => Self::Team,
            "item_slot" => Self::ItemSlot,
            "item_slots" => Self::ItemSlots,
            "slot_source" => Self::SlotSource,
            "resource_location" => Self::Identifier,
            "function" => Self::Function,
            "entity_anchor" => Self::EntityAnchor,
            "int_range" => Self::IntRange,
            "float_range" => Self::FloatRange,
            "dimension" => Self::Dimension,
            "gamemode" => Self::GameMode,
            "template_mirror" => Self::TemplateMirror,
            "template_rotation" => Self::TemplateRotation,
            "heightmap" => Self::Heightmap,
            "swing_animation" => Self::SwingAnimation,
            "uuid" => Self::Uuid,
            "loot_table" => Self::IdOrInline("minecraft:loot_table"),
            "loot_predicate" => Self::IdOrInline("minecraft:predicate"),
            "loot_modifier" => Self::IdOrInline("minecraft:item_modifier"),
            "context_float_provider" => Self::IdOrInline("minecraft:context_float_provider"),
            "context_int_provider" => Self::IdOrInline("minecraft:context_int_provider"),
            "dialog" => Self::IdOrInline("minecraft:dialog"),
            "feature" => Self::IdOrInline("minecraft:worldgen/feature"),
            _ => return Ok(None),
        }))
    }

    /// The `parse` of the argument type. Whether vanilla is sure to take what
    /// was read: some of it is given a meaning only there.
    pub(super) fn read(&self, r: &mut Reader<'_>, words: &Words, selectors: bool) -> Read<bool> {
        const POS3D_INCOMPLETE: &str = "argument.pos3d.incomplete";
        const POS2D_INCOMPLETE: &str = "argument.pos2d.incomplete";
        let start = r.cursor;
        match self {
            Self::Bool => r.read_bool()?,
            Self::Integer(bounds) => read_bounded(r, bounds)?,
            Self::Long(bounds) => read_bounded(r, bounds)?,
            Self::Float(bounds) => read_bounded(r, bounds)?,
            Self::Double(bounds) => read_bounded(r, bounds)?,
            Self::String(Text::Word) | Self::Objective | Self::Team => {
                r.read_unquoted();
            }
            Self::String(Text::Quotable) => {
                r.read_string()?;
            }
            Self::String(Text::Greedy) => r.cursor = r.input.len(),
            Self::Message => message(r, words, selectors)?,
            Self::Identifier | Self::Dimension | Self::ResourceKey(_) => {
                r.read_id()?;
            }
            Self::Function | Self::ResourceOrTagKey(_) => {
                r.eat('#');
                r.read_id().inspect_err(|_| r.cursor = start)?;
            }
            Self::Entity {
                is_single,
                is_player,
            } => {
                let read = selector::read(r, words, selectors)?;
                let error = if *is_single && !read.is_single {
                    if *is_player {
                        "argument.player.toomany"
                    } else {
                        "argument.entity.toomany"
                    }
                } else if *is_player && read.has_entities && !read.is_self {
                    "argument.player.entities"
                } else {
                    return Ok(true);
                };
                return Err(SyntaxError::at(error, 0));
            }
            Self::GameProfile | Self::ScoreHolder { .. } if r.peek() == Some('@') => {
                let read = selector::read(r, words, selectors)?;
                match self {
                    Self::ScoreHolder { is_single: true } if !read.is_single => {
                        return Err(r.error("argument.entity.toomany", Vec::new()));
                    }
                    Self::GameProfile if read.has_entities => {
                        return Err(r.error("argument.player.entities", Vec::new()));
                    }
                    _ => {}
                }
            }
            Self::GameProfile | Self::ScoreHolder { .. } => {
                r.read_while(|c| c != ' ');
            }
            Self::Vec3 | Self::BlockPos if r.peek() == Some('^') => {
                coordinates(r, 3, POS3D_INCOMPLETE, |r| local_coordinate(r, start))?;
            }
            Self::Vec3 => coordinates(r, 3, POS3D_INCOMPLETE, |r| world_coordinate(r, false))?,
            Self::BlockPos => coordinates(r, 3, POS3D_INCOMPLETE, |r| world_coordinate(r, true))?,
            Self::Vec2 => coordinates(r, 2, POS2D_INCOMPLETE, |r| world_coordinate(r, false))?,
            Self::Rotation => coordinates(r, 2, "argument.rotation.incomplete", |r| {
                world_coordinate(r, false)
            })?,
            Self::ColumnPos => coordinates(r, 2, POS2D_INCOMPLETE, |r| world_coordinate(r, true))?,
            Self::Angle => angle(r)?,
            Self::Time { least } => time(r, *least)?,
            Self::GameMode => one_of(r, &GAME_MODES, "argument.gamemode.invalid")?,
            Self::EntityAnchor => {
                one_of(r, &ANCHORS, "argument.anchor.invalid").map_err(|mut error| {
                    error.cursor = Some(start);
                    error
                })?;
            }
            Self::TemplateMirror => one_of(r, &MIRRORS, "argument.enum.invalid")?,
            Self::TemplateRotation => one_of(r, &ROTATIONS, "argument.enum.invalid")?,
            Self::Heightmap => one_of(r, &HEIGHTMAPS, "argument.enum.invalid")?,
            Self::SwingAnimation => one_of(r, &SWINGS, "argument.swing_animation.invalid")?,
            Self::ScoreboardSlot => {
                let slot = r.read_unquoted();
                if !scoreboard_slots().any(|known| known == slot) {
                    let key = "argument.scoreboardDisplaySlot.invalid";
                    return Err(r.error(key, vec![slot.to_owned()]));
                }
            }
            Self::TeamColor => {
                let name = r.read_unquoted();
                if !is_color(name, words.protocol) {
                    return Err(r.error("argument.color.invalid", vec![name.to_owned()]));
                }
            }
            Self::HexColor => {
                let digits = r.read_unquoted();
                if !matches!(digits.len(), 3 | 6) || !digits.chars().all(|c| c.is_ascii_hexdigit())
                {
                    return Err(r.error("argument.hexcolor.invalid", vec![digits.to_owned()]));
                }
            }
            Self::Uuid => {
                let uuid = r.read_while(|c| c.is_ascii_hexdigit() || c == '-');
                if !is_uuid(uuid) {
                    return Err(r.error_at(start, "argument.uuid.invalid", Vec::new()));
                }
            }
            Self::Swizzle => swizzle(r)?,
            Self::Operation => {
                let operation = r.read_while(|c| c != ' ');
                if !OPERATIONS.contains(&operation) {
                    return Err(r.error("arguments.operation.invalid", Vec::new()));
                }
            }
            Self::ObjectiveCriteria => {
                let criterion = r.read_while(|c| c != ' ');
                if !criteria(words).any(|known| known == criterion) {
                    let criterion = vec![criterion.to_owned()];
                    return Err(r.error_at(start, "argument.criteria.invalid", criterion));
                }
            }
            Self::IntRange => {
                read_range::<i32>(r, true)?;
            }
            Self::FloatRange => {
                read_range::<f64>(r, true)?;
            }
            Self::ItemSlot => slot(r, true, words.protocol)?,
            Self::ItemSlots => slot(r, false, words.protocol)?,
            Self::SlotSource => {
                if slot(r, false, words.protocol).is_err() {
                    r.cursor = start;
                    return id_or_inline(r, "minecraft:slot_source", words);
                }
            }
            Self::IdOrInline(registry) => return id_or_inline(r, registry, words),
            Self::Resource(registry) => resource(r, registry, words)?,
            Self::ResourceOrTag(registry) => {
                if !r.eat('#') {
                    resource(r, registry, words)?;
                    return Ok(true);
                }
                let tag = r.read_id().inspect_err(|_| r.cursor = start)?;
                if !words.has_tag(registry, &tag) {
                    let key = "argument.resource_tag.not_found";
                    return Err(r.error_at(start, key, vec![tag, registry.clone()]));
                }
            }
            Self::ResourceSelector(registry) => {
                let pattern = r.read_while(|c| {
                    matches!(c, '0'..='9' | 'a'..='z' | '_' | ':' | '/' | '.' | '-' | '*' | '?')
                });
                let pattern = if pattern.contains(':') {
                    pattern.to_owned()
                } else {
                    format!("minecraft:{pattern}")
                };
                let ids = words.entries(registry).unwrap_or_default();
                if !ids.iter().any(|id| fits(id.as_bytes(), pattern.as_bytes())) {
                    let key = "argument.resource_selector.not_found";
                    return Err(r.error(key, vec![pattern, registry.clone()]));
                }
            }
            Self::BlockState => block_state::read(r, words, false)?,
            Self::BlockPredicate => block_state::read(r, words, true)?,
            Self::ItemStack => {
                item::read_stack(r, words)?;
                return Ok(!r.input[start..r.cursor].contains('='));
            }
            Self::ItemPredicate => {
                item::read_predicate(r, words)?;
                return Ok(!r.input[start..r.cursor].contains(['=', '~']));
            }
            Self::NbtCompound => snbt::read_compound(r)?,
            Self::NbtTag => {
                snbt::read_value(r)?;
            }
            Self::NbtPath => nbt_path(r)?,
            Self::Component => {
                return match snbt::read_value(r)? {
                    Value::String(_) => Ok(true),
                    Value::List => Ok(false),
                    Value::Compound(keys) if !keys.is_empty() => Ok(false),
                    _ => Err(r.error_at(start, "argument.component.invalid", vec![String::new()])),
                };
            }
            Self::Style => {
                return match snbt::read_value(r)? {
                    Value::Compound(keys) => Ok(keys.is_empty()),
                    _ => Err(r.error_at(start, "argument.style.invalid", vec![String::new()])),
                };
            }
            Self::Particle => {
                let particle = r.read_id()?;
                if !words.has(PARTICLE, &particle) {
                    return Err(r.error("particle.notFound", vec![particle]));
                }
                let options = match r.peek() {
                    Some('{') => Some(snbt::read_value(r)?),
                    _ => None,
                };
                let has_some = matches!(options, Some(Value::Compound(keys)) if !keys.is_empty());
                if !has_some && NEEDY_PARTICLES.contains(&&particle["minecraft:".len()..]) {
                    return Err(r.error("particle.invalidOptions", vec![String::new()]));
                }
                return Ok(!has_some);
            }
        }
        Ok(true)
    }
}

/// `IntegerArgumentType.parse` and its long/float/double siblings.
fn read_bounded<T: JavaNumber>(r: &mut Reader<'_>, bounds: &Bounds<T>) -> Read {
    let start = r.cursor;
    let value: T = r.read_number()?;
    let (key, limit) = if value < bounds.least {
        (T::LOW, bounds.least)
    } else if value > bounds.most {
        (T::BIG, bounds.most)
    } else {
        return Ok(());
    };
    Err(r.error_at(start, key, vec![limit.java_string(), value.java_string()]))
}

/// `MinMaxBounds.Bounds.fromReader`. Where `is_ordered`, the ends must be.
pub(super) fn read_range<T: JavaNumber>(
    r: &mut Reader<'_>,
    is_ordered: bool,
) -> Read<(Option<T>, Option<T>)> {
    const EMPTY: &str = "argument.range.empty";
    let start = r.cursor;
    let bound = |r: &mut Reader<'_>| {
        let from = r.cursor;
        while let Some(c) = r.peek()
            && (c.is_ascii_digit() || c == '-' || c == '.' && !r.rest()[1..].starts_with('.'))
        {
            r.cursor += 1;
        }
        let number = &r.input[from..r.cursor];
        if number.is_empty() {
            return Ok(None);
        }
        let value = number.parse::<T>();
        value.map(Some).map_err(|_| SyntaxError {
            key: T::INVALID,
            args: vec![number.to_owned()],
            cursor: Some(start),
        })
    };
    let read = bound(r).and_then(|least| {
        if r.rest().starts_with("..") {
            r.cursor += 2;
            Ok((least, bound(r)?))
        } else {
            Ok((least, least))
        }
    });
    let read = read.and_then(|range| match range {
        (None, None) => Err(SyntaxError::at(EMPTY, start)),
        (Some(least), Some(most)) if is_ordered && least > most => {
            Err(SyntaxError::at("argument.range.swapped", start))
        }
        _ => Ok(range),
    });
    read.inspect_err(|_| r.cursor = start)
}

fn one_of(r: &mut Reader<'_>, known: &[&str], error: &'static str) -> Read {
    let word = r.read_unquoted();
    if known.contains(&word) {
        Ok(())
    } else {
        Err(r.error(error, vec![word.to_owned()]))
    }
}

/// Java's `Math.round(float)`: halves round up, out-of-range saturates.
fn java_round(value: f32) -> i32 {
    let floor = value.floor();
    (if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }) as i32
}

/// `count` coordinates separated by single spaces, as `WorldCoordinates`,
/// `LocalCoordinates` and the two-axis arguments read them.
fn coordinates(
    r: &mut Reader<'_>,
    count: usize,
    incomplete: &'static str,
    coordinate: impl Fn(&mut Reader<'_>) -> Read,
) -> Read {
    let start = r.cursor;
    for i in 0..count {
        if i > 0 && !r.eat(' ') {
            return Err(r.error_at(start, incomplete, Vec::new()));
        }
        coordinate(r)?;
    }
    Ok(())
}

/// `WorldCoordinate.parseInt`/`parseDouble`; an empty absolute number reads
/// as zero.
fn world_coordinate(r: &mut Reader<'_>, is_whole: bool) -> Read {
    if r.peek() == Some('^') {
        return Err(r.error("argument.pos.mixed", Vec::new()));
    }
    if !r.can_read() {
        let key = if is_whole {
            "argument.pos.missing.int"
        } else {
            "argument.pos.missing.double"
        };
        return Err(r.error(key, Vec::new()));
    }
    let is_relative = r.eat('~');
    if r.at_separator() {
        Ok(())
    } else if is_whole && !is_relative {
        r.read_number::<i32>().map(drop)
    } else {
        r.read_number::<f64>().map(drop)
    }
}

/// `LocalCoordinates.readDouble`; `start` is the whole argument's.
fn local_coordinate(r: &mut Reader<'_>, start: usize) -> Read {
    if !r.can_read() {
        return Err(r.error("argument.pos.missing.double", Vec::new()));
    }
    if !r.eat('^') {
        return Err(r.error_at(start, "argument.pos.mixed", Vec::new()));
    }
    if r.at_separator() {
        Ok(())
    } else {
        r.read_number::<f64>().map(drop)
    }
}

/// `AngleArgument.parse`.
fn angle(r: &mut Reader<'_>) -> Read {
    if !r.can_read() {
        return Err(r.error("argument.angle.incomplete", Vec::new()));
    }
    r.eat('~');
    if !r.at_separator() && !r.read_number::<f32>()?.is_finite() {
        return Err(r.error("argument.angle.invalid", Vec::new()));
    }
    Ok(())
}

/// `TimeArgument.parse`.
fn time(r: &mut Reader<'_>, least: i32) -> Read {
    let value: f32 = r.read_number()?;
    let factor = match r.read_unquoted() {
        "d" => 24000,
        "s" => 20,
        "t" | "" => 1,
        _ => return Err(r.error("argument.time.invalid_unit", Vec::new())),
    };
    let ticks = java_round(value * factor as f32);
    if ticks < least {
        return Err(r.error(
            "argument.time.tick_count_too_low",
            vec![least.to_string(), ticks.to_string()],
        ));
    }
    Ok(())
}

/// `MessageArgument.Message.parseText`: the selectors in it have to be right,
/// if the player may use any.
fn message(r: &mut Reader<'_>, words: &Words, selectors: bool) -> Read {
    let length = java_len(r.rest());
    if length > MESSAGE_LENGTH {
        return Err(SyntaxError::anywhere(
            "argument.message.too_long",
            vec![length.to_string(), MESSAGE_LENGTH.to_string()],
        ));
    }
    while selectors && let Some(at) = r.rest().find('@') {
        r.cursor += at;
        let start = r.cursor;
        if let Err(error) = selector::read(r, words, true) {
            if !matches!(
                error.key,
                "argument.entity.selector.missing" | "argument.entity.selector.unknown"
            ) {
                return Err(error);
            }
            r.cursor = start + 1;
        }
    }
    r.cursor = r.input.len();
    Ok(())
}

/// `SwizzleArgument.parse`.
fn swizzle(r: &mut Reader<'_>) -> Read {
    let mut given = Vec::new();
    while let Some(axis) = r.peek().filter(|&c| c != ' ') {
        r.cursor += axis.len_utf8();
        if !matches!(axis, 'x' | 'y' | 'z') || given.contains(&axis) {
            return Err(r.error("arguments.swizzle.invalid", Vec::new()));
        }
        given.push(axis);
    }
    Ok(())
}

pub(super) fn scoreboard_slots() -> impl Iterator<Item = String> {
    let teams = COLORS.iter().map(|color| format!("sidebar.team.{color}"));
    ["list", "sidebar", "below_name"]
        .into_iter()
        .map(String::from)
        .chain(teams)
}

/// The colors by their names: before 26.2 they are told by their letters
/// alone, and `reset` is one of them.
fn is_color(name: &str, protocol: i32) -> bool {
    if protocol >= 776 {
        return COLORS.contains(&name);
    }
    let letters = |name: &str| -> String {
        let lower = name.to_lowercase();
        lower.chars().filter(char::is_ascii_lowercase).collect()
    };
    let name = letters(name);
    name == "reset" || COLORS.iter().any(|color| letters(color) == name)
}

/// The criteria an objective can go by, among them every statistic.
pub(super) fn criteria(words: &Words) -> impl Iterator<Item = String> {
    let teams = COLORS.iter().flat_map(|color| {
        ["teamkill", "killedByTeam"].map(|criterion| format!("{criterion}.{color}"))
    });
    let own = CRITERIA.iter().map(|&criterion| criterion.to_owned());
    let own = own.chain(["trigger".to_owned(), "xp".to_owned()]);
    let kinds = words.entries("minecraft:stat_type").unwrap_or_default();
    let statistics = kinds.iter().flat_map(|kind| {
        let of = match kind.strip_prefix("minecraft:").unwrap_or(kind) {
            "mined" => "minecraft:block",
            "crafted" | "used" | "broken" | "picked_up" | "dropped" => item::ITEM,
            "killed" | "killed_by" => "minecraft:entity_type",
            _ => "minecraft:custom_stat",
        };
        let kind = kind.replace(':', ".");
        let values = words.entries(of).unwrap_or_default().iter();
        values.map(move |value| format!("{kind}:{}", value.replace(':', ".")))
    });
    own.chain(teams).chain(statistics)
}

/// The names of an entity's slots, each with whether it is a single one's.
pub(super) fn slots(protocol: i32) -> impl Iterator<Item = (String, bool)> {
    let mob = if protocol >= 775 {
        "mob.inventory"
    } else {
        "villager"
    };
    let many = [
        ("container", 54),
        ("hotbar", 9),
        ("inventory", 27),
        ("enderchest", 27),
        (mob, 8),
        ("horse", 15),
        ("player.crafting", 4),
    ];
    let many = many.into_iter().flat_map(|(name, count)| {
        let each = (0..count).map(move |slot| (format!("{name}.{slot}"), true));
        each.chain([(format!("{name}.*"), false)])
    });
    let one = [
        "contents",
        "weapon",
        "weapon.mainhand",
        "weapon.offhand",
        "armor.head",
        "armor.chest",
        "armor.legs",
        "armor.feet",
        "armor.body",
        "saddle",
        "horse.chest",
        "player.cursor",
    ];
    let one = one.into_iter().map(|name| (name.to_owned(), true));
    let all = ["weapon.*", "armor.*"].map(|name| (name.to_owned(), false));
    many.chain(one).chain(all)
}

/// `SlotRanges.read`.
fn slot(r: &mut Reader<'_>, is_single: bool, protocol: i32) -> Read {
    let start = r.cursor;
    let name = r.read_while(|c| c != ' ');
    let Some((_, is_one)) = slots(protocol).find(|(known, _)| known == name) else {
        return Err(r.error_at(start, "slot.unknown", vec![name.to_owned()]));
    };
    if is_single && !is_one {
        return Err(r.error("slot.only_single_allowed", vec![name.to_owned()]));
    }
    Ok(())
}

fn resource(r: &mut Reader<'_>, registry: &str, words: &Words) -> Read {
    let id = r.read_id()?;
    if words.has(registry, &id) {
        return Ok(());
    }
    Err(r.error("argument.resource.not_found", vec![id, registry.to_owned()]))
}

/// `ResourceOrIdArgument.parse`. Anything goes where the client doesn't have
/// the registry.
fn id_or_inline(r: &mut Reader<'_>, registry: &str, words: &Words) -> Read<bool> {
    let start = r.cursor;
    r.skip_spaces();
    let from = r.cursor;
    let is_known = words.entries(registry).is_some();
    if let Ok(id) = r.read_id()
        && r.cursor > from
    {
        if is_known && !words.has(registry, &id) {
            let key = "argument.resource_or_id.no_such_element";
            return Err(r.error(key, vec![id, registry.to_owned()]));
        }
        return Ok(true);
    }
    r.cursor = start;
    let value = snbt::read_value(r)?;
    if !is_known {
        return Ok(true);
    }
    // Of the registries the client has, dialogs alone can be written out.
    match value {
        Value::Compound(keys) if keys.iter().any(|key| key == "type") => Ok(false),
        _ => {
            let key = "argument.resource_or_id.failed_to_parse";
            Err(r.error_at(start, key, vec![String::new()]))
        }
    }
}

/// `FilenameUtils.wildcardMatch`.
fn fits(name: &[u8], pattern: &[u8]) -> bool {
    match pattern {
        [] => name.is_empty(),
        [b'*', rest @ ..] => (0..=name.len()).any(|at| fits(&name[at..], rest)),
        [b'?', rest @ ..] => !name.is_empty() && fits(&name[1..], rest),
        [one, rest @ ..] => name.first() == Some(one) && fits(&name[1..], rest),
    }
}

/// `NbtPathArgument.parse`.
fn nbt_path(r: &mut Reader<'_>) -> Read {
    const INVALID: &str = "arguments.nbtpath.node.invalid";
    let mut is_first = true;
    while !r.at_separator() {
        match r.peek() {
            Some('{') if is_first => snbt::read_compound(r)?,
            Some('{') => return Err(r.error(INVALID, Vec::new())),
            Some('[') => {
                r.cursor += 1;
                match r.peek() {
                    Some('{') => snbt::read_compound(r)?,
                    Some(']') => {}
                    _ => {
                        r.read_number::<i32>()?;
                    }
                }
                r.expect(']')?;
            }
            quote => {
                let name = if matches!(quote, Some('"' | '\'')) {
                    r.read_string()?
                } else {
                    let is_plain = |c| !matches!(c, ' ' | '"' | '\'' | '[' | ']' | '.' | '{' | '}');
                    r.read_while(is_plain).to_owned()
                };
                if name.is_empty() {
                    return Err(r.error(INVALID, Vec::new()));
                }
                if r.peek() == Some('{') {
                    snbt::read_compound(r)?;
                }
            }
        }
        is_first = false;
        if !matches!(r.peek(), None | Some(' ' | '[' | '{')) {
            r.expect('.')?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::testing::{entity, integer, parser, words};
    use super::*;

    /// How far it reads.
    fn read(parser: &Parser, input: &str) -> Read<usize> {
        let mut reader = Reader::new(input, 0);
        parser
            .read(&mut reader, words(), true)
            .map(|_| reader.cursor)
    }

    fn error(key: &'static str, args: &[&str], cursor: usize) -> Read<usize> {
        Err(SyntaxError {
            args: args.iter().map(|&arg| arg.to_owned()).collect(),
            ..SyntaxError::at(key, cursor)
        })
    }

    #[test]
    fn numbers_follow_string_reader_rules() {
        let bounded = parser("brigadier:integer", &[3, 0, 0, 0, 0, 0, 0, 0, 10]);
        let positive = parser("brigadier:float", &[1, 0, 0, 0, 0]);
        let bool = parser("brigadier:bool", &[]);
        let time = parser("time", &[0, 0, 0, 0]);
        let some_time = parser("time", &[0, 0, 0, 1]);
        for (parser, input, expected) in [
            (&bounded, "5 x", Ok(1)),
            (
                &bounded,
                "11",
                error("argument.integer.big", &["10", "11"], 0),
            ),
            (
                &bounded,
                "-1",
                error("argument.integer.low", &["0", "-1"], 0),
            ),
            (&integer(), "1.0", error("parsing.int.invalid", &["1.0"], 0)),
            (&integer(), "x", error("parsing.int.expected", &[], 0)),
            (
                &positive,
                "-1.5",
                error("argument.float.low", &["0.0", "-1.5"], 0),
            ),
            (&bool, "true", Ok(4)),
            (&bool, "yes", error("parsing.bool.invalid", &["yes"], 0)),
            (&bool, "\"\"", error("parsing.bool.expected", &[], 2)),
            (&time, "1d", Ok(2)),
            (&time, "1x", error("argument.time.invalid_unit", &[], 2)),
            (
                &some_time,
                "0.4t",
                error("argument.time.tick_count_too_low", &["1", "0"], 4),
            ),
        ] {
            assert_eq!(read(parser, input), expected, "{input:?}");
        }
    }

    #[test]
    fn coordinates_follow_world_and_local_rules() {
        let vec3 = parser("vec3", &[]);
        for (parser, input, expected) in [
            (&vec3, "~ ~1 ^", error("argument.pos.mixed", &[], 5)),
            (&vec3, "^ ^ ^1", Ok(6)),
            // An empty absolute coordinate before a space reads as zero.
            (&vec3, "1  2 3", Ok(4)),
            (&vec3, "1 2", error("argument.pos3d.incomplete", &[], 0)),
            (&parser("column_pos", &[]), "~1 2", Ok(4)),
            (
                &parser("block_pos", &[]),
                "1.5 2 3",
                error("parsing.int.invalid", &["1.5"], 0),
            ),
        ] {
            assert_eq!(read(parser, input), expected, "{input:?}");
        }
    }

    #[test]
    fn identifiers_strings_and_entities() {
        let id = parser("resource_location", &[]);
        for (parser, input, expected) in [
            // Reads nothing; the node then fails on the missing separator.
            (&id, "Minecraft:x", Ok(0)),
            (&id, "a:b:c", error("argument.id.invalid", &[], 0)),
            (&id, "minecraft:stone", Ok(15)),
            (&entity(), "@a[tag=x] hi", Ok(9)),
            (&entity(), "Steve", Ok(5)),
            (&entity(), "\"a b\"", Ok(5)),
            (
                &entity(),
                "abcdefghijklmnopq",
                error("argument.entity.invalid", &[], 0),
            ),
            (
                &entity(),
                "\"a",
                error("parsing.quote.expected.end", &[], 2),
            ),
            (
                &entity(),
                "\"a\\b\"",
                error("parsing.quote.escape", &["b"], 3),
            ),
        ] {
            assert_eq!(read(parser, input), expected, "{input:?}");
        }
        assert!(read(&entity(), "@a[tag=x").is_err());
        let lengths = ["257", "256"].map(str::to_owned).to_vec();
        assert_eq!(
            read(&parser("message", &[]), &"a".repeat(257)),
            Err(SyntaxError::anywhere("argument.message.too_long", lengths))
        );
    }
}
