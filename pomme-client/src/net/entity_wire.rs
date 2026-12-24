//! The entity lifecycle, movement and event packets, decoded by pomme for
//! every session: translated frames already carry the native layout, and
//! only `add_entity`'s entity type needs a registry remap.

use azalea_registry::Registry;
use azalea_registry::builtin::EntityKind;
use crossbeam_channel::Sender;
use pomme_protocol::codec::DecodeResult;
use pomme_protocol::entity::{self, EntityPacket};
use pomme_protocol::{ClientRegistry, RegistryTable};

use super::NetworkEvent;
use super::handler::send_ordered;

/// `ClientboundAnimatePacket` actions.
const SWING_MAIN_HAND: u8 = 0;
const WAKE_UP: u8 = 2;
const SWING_OFF_HAND: u8 = 3;

/// Decodes an entity packet; `None` for any other packet.
pub(super) fn handle_raw_entity_packet(
    packet_id: u32,
    payload: &[u8],
    event_tx: &Sender<NetworkEvent>,
) -> Option<DecodeResult<()>> {
    Some(
        super::read_raw_packet(packet_id, payload, entity::read)?.map(|packet| {
            if let Some(event) = event(packet) {
                send_ordered(event_tx, event);
            }
        }),
    )
}

/// The client event for a packet, if the client acts on it.
fn event(packet: EntityPacket) -> Option<NetworkEvent> {
    Some(match packet {
        EntityPacket::Add {
            id,
            uuid,
            entity_type,
            position,
            movement,
            x_rot,
            y_rot,
            y_head_rot,
            data,
        } => {
            let Some(entity_type) = native_entity_type(entity_type) else {
                tracing::debug!("Dropping entity {id} of an unknown type {entity_type}");
                return None;
            };
            NetworkEvent::EntitySpawned {
                id,
                uuid: uuid::Uuid::from_u128(uuid),
                entity_type,
                position: position.into(),
                velocity: movement,
                y_rot_deg: y_rot,
                x_rot_deg: x_rot,
                head_y_rot_deg: y_head_rot,
                data,
            }
        }
        EntityPacket::Remove { ids } => NetworkEvent::EntitiesRemoved { ids },
        EntityPacket::Move {
            id,
            delta,
            rotation,
            path,
            on_ground,
        } => NetworkEvent::EntityMoved {
            id,
            delta,
            rotation,
            path,
            on_ground,
        },
        // Unlike a teleport, a position sync doesn't change velocity.
        EntityPacket::PositionSync {
            id,
            values,
            path,
            on_ground,
        } => NetworkEvent::EntityTeleported {
            id,
            position: values.position.into(),
            velocity: None,
            y_rot_deg: values.y_rot,
            x_rot_deg: values.x_rot,
            relative: Default::default(),
            path,
            on_ground,
        },
        EntityPacket::Teleport {
            id,
            change,
            relative,
            on_ground,
        } => NetworkEvent::EntityTeleported {
            id,
            position: change.position.into(),
            velocity: Some(change.delta),
            y_rot_deg: change.y_rot,
            x_rot_deg: change.x_rot,
            relative,
            path: Vec::new(),
            on_ground,
        },
        EntityPacket::Motion { id, velocity } => NetworkEvent::EntityMotion { id, velocity },
        EntityPacket::ProjectilePower { id, power } => NetworkEvent::ProjectilePower { id, power },
        EntityPacket::RotateHead { id, y_head_rot } => NetworkEvent::EntityHeadRotation {
            id,
            head_y_rot_deg: y_head_rot,
        },
        // Either hand's swing drives the zombie attack swing (skeleton aim
        // uses the aggressive flag instead); WAKE_UP is vanilla
        // `handleAnimate`'s `stopSleepInBed(false, false)`.
        EntityPacket::Animate { id, action } => match action {
            SWING_MAIN_HAND | SWING_OFF_HAND => NetworkEvent::EntitySwing {
                id,
                off_hand: action == SWING_OFF_HAND,
            },
            WAKE_UP => NetworkEvent::EntityWakeUp { id },
            _ => return None,
        },
        EntityPacket::Event { id, event } => entity_event(id, event)?,
        EntityPacket::HurtAnimation { id, yaw } => NetworkEvent::HurtAnimation { id, yaw },
        EntityPacket::Damage { id, .. } => NetworkEvent::EntityDamaged { id },
        EntityPacket::TakeItem {
            item,
            collector,
            amount,
        } => NetworkEvent::ItemPickedUp {
            item_id: item,
            collector_id: collector,
            amount,
        },
        EntityPacket::Passengers {
            vehicle,
            passengers,
        } => NetworkEvent::SetPassengers {
            vehicle,
            passengers,
        },
        EntityPacket::Link { source, holder } => NetworkEvent::EntityLeash { id: source, holder },
    })
}

/// `Entity.handleEntityEvent`'s ids the client acts on.
fn entity_event(id: i32, event: i8) -> Option<NetworkEvent> {
    if let Some(status) = crate::entity::status::EntityStatus::from_event(event) {
        return Some(NetworkEvent::EntityStatus { id, status });
    }
    Some(match event {
        1 => NetworkEvent::RabbitJump { id },
        3 => NetworkEvent::EntityDied { id },
        4 => NetworkEvent::GolemPunch { id },
        8 => NetworkEvent::WolfShaking { id, shaking: true },
        9 => NetworkEvent::FinishUseItem { id },
        10 => NetworkEvent::SheepEatStart { id },
        11 => NetworkEvent::GolemOfferFlower { id, offering: true },
        17 => NetworkEvent::FireworkExplode { id },
        19 => NetworkEvent::SquidTentacleReset { id },
        24..=28 => NetworkEvent::PermissionLevel {
            id,
            level: (event - 24) as u8,
        },
        34 => NetworkEvent::GolemOfferFlower {
            id,
            offering: false,
        },
        45 => NetworkEvent::FoxEat { id },
        56 => NetworkEvent::WolfShaking { id, shaking: false },
        58 => NetworkEvent::GoatRam { id, lowering: true },
        59 => NetworkEvent::GoatRam {
            id,
            lowering: false,
        },
        63 => NetworkEvent::SnifferDigging { id },
        64 => NetworkEvent::ArmadilloPeek { id },
        71 | 72 => NetworkEvent::BoatOverColumn {
            id,
            launch: event == 72,
        },
        _ => return None,
    })
}

/// The wire entity type in the native registry; translated sessions remap
/// it from their version's ids.
fn native_entity_type(id: u32) -> Option<EntityKind> {
    let native = super::translate::native_id(ClientRegistry::EntityType, id)
        .or_else(|| stand_in(crate::version::session_protocol(), id))?;
    EntityKind::from_u32(native)
}

/// The native type that stands in for one the native version lacks: a boat of
/// a wood it doesn't know (26.3's poplar) must be rowed all the same, and
/// looks like an oak one.
// TODO: the cushion, 26.3's other seat, which stays unknown.
fn stand_in(protocol: i32, id: u32) -> Option<u32> {
    let kind = ClientRegistry::EntityType;
    let table = RegistryTable::for_protocol(protocol)?;
    let like = match table.name_of(kind, id)? {
        "poplar_boat" => "oak_boat",
        "poplar_chest_boat" => "oak_chest_boat",
        _ => return None,
    };
    RegistryTable::native().id_of(kind, like)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_poplar_boat_rows_like_an_oak_one() {
        let table = RegistryTable::for_protocol(777).unwrap();
        let known = |name| {
            let id = table.id_of(ClientRegistry::EntityType, name).unwrap();
            stand_in(777, id).and_then(EntityKind::from_u32)
        };
        assert_eq!(known("poplar_boat"), Some(EntityKind::OakBoat));
        assert_eq!(known("poplar_chest_boat"), Some(EntityKind::OakChestBoat));
        assert_eq!(known("cushion"), None);
    }
}
