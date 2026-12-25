//! Pomme-owned outbound packet encoding, sent through the connection's raw
//! write path (which still handles framing/compression/encryption). Grows as
//! packets migrate off azalea's serializers.

use glam::DVec3;

use crate::packets::{Direction, PacketTable, Phase};

pub fn game_serverbound_id(name: &str) -> u32 {
    PacketTable::native()
        .id(Phase::Game, Direction::Serverbound, name)
        .unwrap_or_else(|| panic!("{name} missing from packet table"))
}

/// Vanilla `ServerboundInteractPacket`: right-click on an entity with `hand`
/// (0 main, 1 off). `location` is the hit point relative to the entity origin.
pub fn encode_interact(entity_id: i32, hand: u32, location: DVec3, sneaking: bool) -> Vec<u8> {
    let mut buf = Vec::new();
    write_varint(&mut buf, game_serverbound_id("interact"));
    write_varint(&mut buf, entity_id as u32);
    write_varint(&mut buf, hand);
    write_lp_vec3(&mut buf, location);
    buf.push(sneaking as u8);
    buf
}

/// Vanilla `ServerboundAttackPacket`: left-click on an entity. Encoded here
/// because azalea serializes the entity id as a fixed i32 instead of a
/// varint.
pub fn encode_attack(entity_id: i32) -> Vec<u8> {
    let mut buf = Vec::new();
    write_varint(&mut buf, game_serverbound_id("attack"));
    write_varint(&mut buf, entity_id as u32);
    buf
}

/// Vanilla `ServerboundPlayerActionPacket` with action `STAB` (7): a
/// piercing weapon's jab, which the server resolves along the weapon's
/// reach. The position, face and sequence are unused (zero, `DOWN`, 0), and
/// azalea's action enum stops before it.
pub fn encode_stab() -> Vec<u8> {
    let mut buf = Vec::new();
    write_varint(&mut buf, game_serverbound_id("player_action"));
    write_varint(&mut buf, 7);
    buf.extend_from_slice(&0i64.to_be_bytes());
    buf.push(0);
    write_varint(&mut buf, 0);
    buf
}

/// `ServerboundSpectatorActionPacket`: a spectator clicked `entity`, or
/// nothing.
pub fn encode_spectator_action(entity: Option<i32>) -> Vec<u8> {
    let mut buf = Vec::new();
    write_varint(&mut buf, game_serverbound_id("spectator_action"));
    write_varint(&mut buf, entity.map_or(0, |id| id as u32 + 1));
    buf
}

/// 26.3's `CHANGE_DESTROY_DIRECTION` player action: the dug block is now dug
/// from another face. The 26.2 layout this is written in has no such action,
/// so it takes the id after the last (`STAB`), which only 26.3's translation
/// knows ([`CHANGE_DESTROY_DIRECTION`]).
pub fn encode_change_destroy_direction([x, y, z]: [i32; 3], face: u32) -> Vec<u8> {
    let mut buf = Vec::new();
    write_varint(&mut buf, game_serverbound_id("player_action"));
    write_varint(&mut buf, CHANGE_DESTROY_DIRECTION);
    let packed = (i64::from(x) & 0x3FF_FFFF) << 38
        | (i64::from(z) & 0x3FF_FFFF) << 12
        | i64::from(y) & 0xFFF;
    buf.extend_from_slice(&packed.to_be_bytes());
    buf.push(face as u8);
    write_varint(&mut buf, 0);
    buf
}

/// The stand-in id [`encode_change_destroy_direction`] writes.
pub const CHANGE_DESTROY_DIRECTION: u32 = 8;

/// Vanilla `ServerboundMoveVehiclePacket`: where the vehicle the client
/// drives now is (a ridden horse), its rotation and whether it's on the
/// ground. azalea's lacks the ground flag 1.21.4 added.
pub fn encode_move_vehicle(position: DVec3, y_rot: f32, x_rot: f32, on_ground: bool) -> Vec<u8> {
    let mut buf = Vec::new();
    write_varint(&mut buf, game_serverbound_id("move_vehicle"));
    for v in [position.x, position.y, position.z] {
        buf.extend_from_slice(&v.to_be_bytes());
    }
    buf.extend_from_slice(&y_rot.to_be_bytes());
    buf.extend_from_slice(&x_rot.to_be_bytes());
    buf.push(on_ground as u8);
    buf
}

/// Vanilla `ServerboundPaddleBoatPacket`: which of the rowed boat's paddles
/// are in the water.
pub fn encode_paddle_boat(left: bool, right: bool) -> Vec<u8> {
    let mut buf = Vec::new();
    write_varint(&mut buf, game_serverbound_id("paddle_boat"));
    buf.push(left as u8);
    buf.push(right as u8);
    buf
}

/// Vanilla 26.2 `ServerboundPickItemFromBlockPacket`: packed BlockPos then
/// whether Ctrl requested block-entity/component data.
pub fn encode_pick_item_from_block(x: i32, y: i32, z: i32, include_data: bool) -> Vec<u8> {
    let mut buf = Vec::new();
    write_varint(&mut buf, game_serverbound_id("pick_item_from_block"));
    let packed = ((i64::from(x) & 0x3ff_ffff) << 38)
        | ((i64::from(z) & 0x3ff_ffff) << 12)
        | (i64::from(y) & 0xfff);
    buf.extend_from_slice(&packed.to_be_bytes());
    buf.push(include_data as u8);
    buf
}

/// What a `ServerboundSetStructureBlockPacket` carries: everything the
/// structure block's screen holds, and what the server is to do about it.
pub struct StructureBlockUpdate<'a> {
    pub pos: (i32, i32, i32),
    /// `StructureBlockEntity.UpdateType`'s ordinal: update the data, save,
    /// load, or scan for the area.
    pub update: u32,
    /// `StructureMode`'s ordinal.
    pub mode: u32,
    pub name: &'a str,
    pub offset: [i8; 3],
    pub size: [i8; 3],
    /// `Mirror`'s and `Rotation`'s ordinals.
    pub mirror: u32,
    pub rotation: u32,
    pub data: &'a str,
    pub integrity: f32,
    pub seed: i64,
    pub ignore_entities: bool,
    pub show_air: bool,
    pub show_bounding_box: bool,
    pub strict: bool,
}

/// Vanilla `ServerboundSetStructureBlockPacket.write`.
pub fn encode_set_structure_block(update: &StructureBlockUpdate) -> Vec<u8> {
    let mut buf = Vec::new();
    write_varint(&mut buf, game_serverbound_id("set_structure_block"));
    let (x, y, z) = update.pos;
    let packed = ((i64::from(x) & 0x3ff_ffff) << 38)
        | ((i64::from(z) & 0x3ff_ffff) << 12)
        | (i64::from(y) & 0xfff);
    buf.extend_from_slice(&packed.to_be_bytes());
    write_varint(&mut buf, update.update);
    write_varint(&mut buf, update.mode);
    write_utf(&mut buf, update.name);
    buf.extend(update.offset.iter().chain(&update.size).map(|v| *v as u8));
    write_varint(&mut buf, update.mirror);
    write_varint(&mut buf, update.rotation);
    write_utf(&mut buf, update.data);
    buf.extend_from_slice(&update.integrity.to_be_bytes());
    write_varlong(&mut buf, update.seed as u64);
    buf.push(
        u8::from(update.ignore_entities)
            | u8::from(update.show_air) << 1
            | u8::from(update.show_bounding_box) << 2
            | u8::from(update.strict) << 3,
    );
    buf
}

/// Vanilla 26.2 `ServerboundPickItemFromEntityPacket`: entity VarInt then
/// the Ctrl/include-data flag.
pub fn encode_pick_item_from_entity(entity_id: i32, include_data: bool) -> Vec<u8> {
    let mut buf = Vec::new();
    write_varint(&mut buf, game_serverbound_id("pick_item_from_entity"));
    write_varint(&mut buf, entity_id as u32);
    buf.push(include_data as u8);
    buf
}

/// Vanilla 26.2 `ServerboundPlaceRecipePacket`: container id, recipe display
/// id, then whether Shift requested the maximum craftable amount.
pub fn encode_place_recipe(
    container_id: i32,
    recipe_display_id: u32,
    use_max_items: bool,
) -> Vec<u8> {
    let mut buf = Vec::new();
    write_varint(&mut buf, game_serverbound_id("place_recipe"));
    write_varint(&mut buf, container_id as u32);
    write_varint(&mut buf, recipe_display_id);
    buf.push(use_max_items as u8);
    buf
}

/// Vanilla `RecipeBookType` enum order used by the settings packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum RecipeBookType {
    Crafting = 0,
    Furnace = 1,
    BlastFurnace = 2,
    Smoker = 3,
}

/// Vanilla 26.2 `ServerboundRecipeBookChangeSettingsPacket`.
pub fn encode_recipe_book_change_settings(
    kind: RecipeBookType,
    open: bool,
    filtering: bool,
) -> Vec<u8> {
    let mut buf = Vec::new();
    write_varint(&mut buf, game_serverbound_id("recipe_book_change_settings"));
    write_varint(&mut buf, kind as u32);
    buf.push(open as u8);
    buf.push(filtering as u8);
    buf
}

/// Vanilla 26.2 `ServerboundRecipeBookSeenRecipePacket`.
pub fn encode_recipe_book_seen_recipe(recipe_display_id: u32) -> Vec<u8> {
    let mut buf = Vec::new();
    write_varint(&mut buf, game_serverbound_id("recipe_book_seen_recipe"));
    write_varint(&mut buf, recipe_display_id);
    buf
}

/// Vanilla 26.2 `ServerboundSetCreativeModeSlotPacket`: the slot, then
/// `ItemStack.OPTIONAL_UNTRUSTED_STREAM_CODEC`, whose patch length-prefixes
/// each component value.
pub fn encode_set_creative_mode_slot(slot: i16, stack: Option<&crate::item::ItemStack>) -> Vec<u8> {
    let mut buf = Vec::new();
    write_varint(&mut buf, game_serverbound_id("set_creative_mode_slot"));
    buf.extend(slot.to_be_bytes());
    crate::item::write_stack(&mut buf, stack, true);
    buf
}

/// `HashedStack.ActualItem`: a stack as a click tells the server of it, with a
/// checksum in place of each component's value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HashedItem {
    pub item: u32,
    pub count: i32,
    pub added: Vec<(u32, u32)>,
    pub removed: Vec<u32>,
}

/// `ServerboundContainerClickPacket`: a click in a menu and what the client
/// expects of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerClick {
    pub container_id: i32,
    pub state_id: u32,
    pub slot: i16,
    pub button: u8,
    /// A `ContainerInput` id.
    pub input: u32,
    /// The slots whose stacks changed.
    pub changed: Vec<(u16, Option<HashedItem>)>,
    /// What the cursor holds now.
    pub carried: Option<HashedItem>,
}

pub fn encode_container_click(click: &ContainerClick) -> Vec<u8> {
    fn write_item(buf: &mut Vec<u8>, item: Option<&HashedItem>) {
        buf.push(item.is_some() as u8);
        let Some(item) = item else { return };
        write_varint(buf, item.item);
        write_varint(buf, item.count as u32);
        write_varint(buf, item.added.len() as u32);
        for (id, hash) in &item.added {
            write_varint(buf, *id);
            buf.extend(hash.to_be_bytes());
        }
        write_varint(buf, item.removed.len() as u32);
        for id in &item.removed {
            write_varint(buf, *id);
        }
    }
    let mut buf = Vec::new();
    write_varint(&mut buf, game_serverbound_id("container_click"));
    write_varint(&mut buf, click.container_id as u32);
    write_varint(&mut buf, click.state_id);
    buf.extend(click.slot.to_be_bytes());
    buf.push(click.button);
    write_varint(&mut buf, click.input);
    write_varint(&mut buf, click.changed.len() as u32);
    for slot in map_order(click.changed.iter().map(|(slot, _)| *slot)) {
        let changed = click.changed.iter().find(|(changed, _)| *changed == slot);
        buf.extend(slot.to_be_bytes());
        write_item(&mut buf, changed.and_then(|(_, item)| item.as_ref()));
    }
    write_item(&mut buf, click.carried.as_ref());
    buf
}

/// The order `Int2ObjectOpenHashMap`, which vanilla collects the changed slots
/// in from the first to the last, hands `slots` out in.
fn map_order(slots: impl Iterator<Item = u16>) -> Vec<u16> {
    /// The empty place `slot` goes to in a table of a power of two places.
    fn place(table: &[Option<u16>], slot: u16) -> usize {
        let mask = table.len() - 1;
        let hash = u32::from(slot).wrapping_mul(0x9E37_79B9);
        let mut at = (hash ^ (hash >> 16)) as usize & mask;
        while table[at].is_some() {
            at = (at + 1) & mask;
        }
        at
    }
    let mut slots: Vec<u16> = slots.collect();
    slots.sort_unstable();
    slots.dedup();
    let mut table: Vec<Option<u16>> = vec![None; 32];
    for (taken, &slot) in slots.iter().enumerate() {
        // Zero has a place of its own.
        if slot != 0 {
            let at = place(&table, slot);
            table[at] = Some(slot);
        }
        if taken >= table.len() / 4 * 3 {
            let mut larger = vec![None; table.len() * 2];
            for slot in table.iter().rev().flatten() {
                let at = place(&larger, *slot);
                larger[at] = Some(*slot);
            }
            table = larger;
        }
    }
    let zero = slots.first().copied().filter(|slot| *slot == 0);
    zero.into_iter()
        .chain(table.into_iter().rev().flatten())
        .collect()
}

/// Reads one varint, advancing `pos`; `None` on truncation or overlong data.
pub fn read_varint(bytes: &[u8], pos: &mut usize) -> Option<u32> {
    let mut v = 0u32;
    for shift in 0..5 {
        let byte = *bytes.get(*pos)?;
        *pos += 1;
        v |= u32::from(byte & 0x7F) << (shift * 7);
        if byte & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

pub fn write_varint(buf: &mut Vec<u8>, mut v: u32) {
    loop {
        let byte = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            buf.push(byte);
            return;
        }
        buf.push(byte | 0x80);
    }
}

/// Vanilla `VarLong.write`.
pub fn write_varlong(buf: &mut Vec<u8>, mut v: u64) {
    loop {
        let byte = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            buf.push(byte);
            return;
        }
        buf.push(byte | 0x80);
    }
}

/// Vanilla `Utf8String.write`: a varint byte length, then UTF-8.
pub fn write_utf(buf: &mut Vec<u8>, s: &str) {
    write_varint(buf, s.len() as u32);
    buf.extend_from_slice(s.as_bytes());
}

/// Vanilla `LpVec3.write`: a low-precision vec3. Each component is quantized
/// to 15 bits of the fraction `component / scale`, packed with the scale's low
/// 2 bits (plus a continuation flag and varint for larger scales) into 6
/// bytes.
pub fn write_lp_vec3(buf: &mut Vec<u8>, v: DVec3) {
    const ABS_MAX_VALUE: f64 = 1.717_986_918_3e10;
    const ABS_MIN_VALUE: f64 = 3.051_944_088_384_301e-5;

    fn sanitize(value: f64) -> f64 {
        if value.is_nan() {
            0.0
        } else {
            value.clamp(-ABS_MAX_VALUE, ABS_MAX_VALUE)
        }
    }
    // Java `Math.round`: round half up, not half to even.
    fn pack(value: f64) -> u64 {
        ((value * 0.5 + 0.5) * 32766.0 + 0.5).floor() as u64
    }

    let x = sanitize(v.x);
    let y = sanitize(v.y);
    let z = sanitize(v.z);
    let chessboard_length = x.abs().max(y.abs()).max(z.abs());
    if chessboard_length < ABS_MIN_VALUE {
        buf.push(0);
        return;
    }
    let scale = chessboard_length.ceil() as u64;
    let is_partial = (scale & 3) != scale;
    let markers = if is_partial { (scale & 3) | 4 } else { scale };
    let buffer = markers
        | pack(x / scale as f64) << 3
        | pack(y / scale as f64) << 18
        | pack(z / scale as f64) << 33;
    buf.push(buffer as u8);
    buf.push((buffer >> 8) as u8);
    buf.extend_from_slice(&((buffer >> 16) as u32).to_be_bytes());
    if is_partial {
        write_varint(buf, (scale >> 2) as u32);
    }
}

/// Vanilla `LpVec3.read`, the inverse of [`write_lp_vec3`]; advances `pos`.
pub fn read_lp_vec3(bytes: &[u8], pos: &mut usize) -> Option<DVec3> {
    fn unpack(value: u64) -> f64 {
        (value & 0x7FFF).min(32766) as f64 * 2.0 / 32766.0 - 1.0
    }

    let lowest = *bytes.get(*pos)?;
    *pos += 1;
    if lowest == 0 {
        return Some(DVec3::ZERO);
    }
    let middle = *bytes.get(*pos)?;
    *pos += 1;
    let highest = u32::from_be_bytes(bytes.get(*pos..*pos + 4)?.try_into().ok()?);
    *pos += 4;
    let buffer = (u64::from(highest) << 16) | (u64::from(middle) << 8) | u64::from(lowest);
    let mut scale = u64::from(lowest & 3);
    if lowest & 4 != 0 {
        scale |= u64::from(read_varint(bytes, pos)?) << 2;
    }
    Some(DVec3::new(
        unpack(buffer >> 3) * scale as f64,
        unpack(buffer >> 18) * scale as f64,
        unpack(buffer >> 33) * scale as f64,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The azalea LpVec3 round-trip cross-check lives in pomme-client's
    // net::azalea_compat (this crate stays azalea-free).

    #[test]
    fn interact_packet_layout() {
        // id 0x1A, entity id 42, hand, LpVec3 zero byte, sneaking.
        assert_eq!(
            encode_interact(42, 0, DVec3::ZERO, true),
            [0x1A, 42, 0, 0, 1]
        );
        assert_eq!(
            encode_interact(42, 1, DVec3::ZERO, false),
            [0x1A, 42, 1, 0, 0]
        );
    }

    #[test]
    fn attack_packet_layout() {
        // id 0x01, entity id 42.
        assert_eq!(encode_attack(42), [0x01, 42]);
    }

    #[test]
    fn pick_item_packet_layouts() {
        assert_eq!(
            encode_pick_item_from_block(1, 2, 3, true),
            [0x24, 0, 0, 0, 64, 0, 0, 48, 2, 1]
        );
        assert_eq!(
            encode_pick_item_from_block(-1, -2, -3, false),
            [0x24, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xdf, 0xfe, 0]
        );
        assert_eq!(encode_pick_item_from_entity(42, false), [0x25, 42, 0]);
        assert_eq!(
            encode_pick_item_from_entity(300, true),
            [0x25, 0xac, 0x02, 1]
        );
    }

    #[test]
    fn recipe_book_packet_layouts() {
        // Packet ids come from the native 26.2 serverbound table.
        assert_eq!(encode_place_recipe(7, 300, true), [0x27, 7, 0xac, 0x02, 1]);
        assert_eq!(
            encode_recipe_book_change_settings(RecipeBookType::BlastFurnace, true, false),
            [0x2e, 2, 1, 0]
        );
        assert_eq!(encode_recipe_book_seen_recipe(300), [0x2f, 0xac, 0x02]);
    }

    #[test]
    fn container_click_packet_layout() {
        let sword = HashedItem {
            item: 200,
            count: 1,
            added: vec![(3, 0x0102_0304)],
            removed: vec![9],
        };
        let click = ContainerClick {
            container_id: 2,
            state_id: 300,
            slot: -999,
            button: 1,
            input: 4,
            changed: vec![(5, Some(sword.clone())), (37, None)],
            carried: Some(sword),
        };
        let sword = [1, 0xC8, 1, 1, 1, 3, 1, 2, 3, 4, 1, 9];
        let mut expected = Vec::new();
        write_varint(&mut expected, game_serverbound_id("container_click"));
        expected.extend([2, 0xAC, 2, 0xFC, 0x19, 1, 4, 2]);
        expected.extend([0, 37, 0]);
        expected.extend([0, 5]);
        expected.extend(sword);
        expected.extend(sword);
        assert_eq!(encode_container_click(&click), expected);
    }

    /// Printed by fastutil 8.5.18, 26.3's, whose maps go like 1.21.11's
    /// 8.5.15.
    #[test]
    fn changed_slots_go_in_the_order_of_vanillas_map() {
        let order = |slots: std::ops::Range<u16>| map_order(slots.into_iter());
        assert_eq!(map_order([0].into_iter()), [0]);
        assert_eq!(map_order([36, 9].into_iter()), [9, 36]);
        assert_eq!(order(0..5), [0, 2, 4, 1, 3]);
        assert_eq!(
            map_order([5, 10, 37, 44, 45].into_iter()),
            [37, 10, 5, 45, 44]
        );
        assert_eq!(
            map_order([1, 17, 33, 49, 65].into_iter()),
            [33, 49, 1, 65, 17]
        );
        assert_eq!(
            order(9..36),
            [
                33, 29, 25, 12, 13, 9, 30, 28, 24, 18, 26, 16, 17, 19, 23, 20, 22, 21, 35, 27, 15,
                14, 10, 11, 31, 32, 34
            ]
        );
        assert_eq!(
            order(0..90),
            [
                0, 33, 58, 25, 50, 49, 75, 74, 8, 9, 67, 65, 57, 24, 59, 26, 16, 17, 23, 18, 35,
                60, 39, 56, 27, 47, 51, 48, 55, 52, 31, 32, 34, 36, 38, 46, 40, 41, 45, 44, 42, 43,
                70, 29, 78, 4, 37, 54, 12, 13, 71, 53, 69, 61, 30, 28, 63, 19, 62, 21, 22, 20, 64,
                89, 2, 88, 6, 87, 68, 15, 14, 85, 76, 73, 72, 11, 10, 84, 1, 3, 83, 7, 77, 79, 5,
                82, 80, 86, 81, 66
            ]
        );
    }

    #[test]
    fn lp_vec3_round_trip() {
        for v in [
            DVec3::ZERO,
            DVec3::new(0.25, -0.5, 0.75),
            DVec3::new(1.5, -2.0, 3.25),
            DVec3::new(100.0, -250.5, 0.125),
        ] {
            let mut buf = Vec::new();
            write_lp_vec3(&mut buf, v);
            let mut pos = 0;
            let read = read_lp_vec3(&buf, &mut pos).unwrap();
            assert_eq!(pos, buf.len());
            // 15-bit quantization per axis, scaled by the chessboard length.
            let tolerance = v.abs().max_element().ceil().max(1.0) / 16383.0;
            assert!((read - v).abs().max_element() <= tolerance, "{v} -> {read}");
        }
    }

    #[test]
    fn varint_round_trip() {
        for v in [0u32, 1, 127, 128, 300, 25565, u32::MAX] {
            let mut buf = Vec::new();
            write_varint(&mut buf, v);
            let mut pos = 0;
            assert_eq!(read_varint(&buf, &mut pos), Some(v));
            assert_eq!(pos, buf.len());
        }
    }

    #[test]
    fn varlong_layout() {
        let encode = |v| {
            let mut buf = Vec::new();
            write_varlong(&mut buf, v);
            buf
        };
        assert_eq!(encode(0), [0x00]);
        assert_eq!(encode(300), [0xAC, 0x02]);
        assert_eq!(encode(24_000), [0xC0, 0xBB, 0x01]);
        assert_eq!(
            encode(u64::MAX),
            [0xFF; 9].into_iter().chain([0x01]).collect::<Vec<_>>()
        );
        for v in [0, 300, 24_000, u64::MAX] {
            let bytes = encode(v);
            let mut r = crate::codec::Reader::new(&bytes);
            assert_eq!(r.varlong().unwrap(), v);
            assert_eq!(r.remaining(), 0);
        }
    }
}
