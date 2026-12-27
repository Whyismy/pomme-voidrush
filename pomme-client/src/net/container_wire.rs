//! Container, inventory and equipment packets, decoded by pomme for every
//! session, their stacks in the wire version's item grammar
//! ([`WireItems`]). Menu ids are remapped from the wire version's.

use azalea_inventory::ItemStack;
use azalea_inventory::components::EquipmentSlot;
use azalea_registry::Registry;
use azalea_registry::builtin::MenuKind;
use crossbeam_channel::Sender;
use pomme_protocol::codec::{DecodeResult, Reader};
use pomme_protocol::container::{self, ContainerPacket};
use pomme_protocol::{ClientRegistry, item};

use super::NetworkEvent;
use super::handler::send_ordered;
use super::item_codec::WireItems;
use super::translate::native_id;

/// Decodes a container packet; `None` for any other packet.
pub(super) fn handle_raw_container_packet(
    packet_id: u32,
    payload: &[u8],
    event_tx: &Sender<NetworkEvent>,
) -> Option<DecodeResult<()>> {
    let items = WireItems::of_session();
    let read = |name: &str, r: &mut Reader| container::read(items.codec(), name, r);
    Some(
        super::read_raw_packet(packet_id, payload, read)?.map(|packet| {
            if let Some(event) = event(packet, items) {
                send_ordered(event_tx, event);
            }
        }),
    )
}

/// The client event for a packet whose stacks are `items`', if the client acts
/// on it.
pub(super) fn event(packet: ContainerPacket, items: WireItems) -> Option<NetworkEvent> {
    let stack =
        |stack: Option<item::ItemStack>| stack.map_or(ItemStack::Empty, |stack| items.stack(stack));
    Some(match packet {
        ContainerPacket::OpenScreen {
            container_id,
            menu,
            title,
        } => {
            let Some(menu_type) =
                native_id(ClientRegistry::Menu, menu).and_then(MenuKind::from_u32)
            else {
                tracing::debug!("Ignoring a screen with unknown menu {menu}");
                return None;
            };
            let title = match super::chat::read_component(&title, &mut 0) {
                Ok(title) => title.plain_text(),
                Err(e) => {
                    tracing::debug!("Unreadable screen title: {e}");
                    String::new()
                }
            };
            NetworkEvent::OpenScreen {
                container_id,
                menu_type,
                title,
            }
        }
        ContainerPacket::Content {
            container_id,
            state_id,
            items: contents,
            carried,
        } => NetworkEvent::ContainerContent {
            container_id,
            items: contents.into_iter().map(stack).collect(),
            carried: stack(carried),
            state_id,
        },
        ContainerPacket::Slot {
            container_id,
            state_id,
            slot,
            item,
        } => NetworkEvent::ContainerSlot {
            container_id,
            index: slot as u16,
            item: stack(item),
            state_id,
        },
        ContainerPacket::Data {
            container_id,
            id,
            value,
        } => NetworkEvent::ContainerData {
            container_id,
            id: id as u16,
            value: value as u16,
        },
        ContainerPacket::Close { .. } => NetworkEvent::ContainerClosed,
        ContainerPacket::OpenBook { off_hand } => NetworkEvent::OpenBook { off_hand },
        ContainerPacket::MountScreenOpen {
            container_id,
            columns,
            entity,
        } => NetworkEvent::MountScreenOpen {
            container_id,
            columns,
            entity,
        },
        ContainerPacket::MerchantOffers {
            container_id,
            offers,
            level,
            xp,
            show_progress,
            can_restock,
        } => NetworkEvent::MerchantOffers {
            container_id,
            offers: offers
                .into_iter()
                .map(|offer| crate::ui::merchant::Offer {
                    base_cost_a: stack(Some(offer.base_cost_a)),
                    result: stack(Some(offer.result)),
                    cost_b: stack(offer.cost_b),
                    // `MerchantOffer.setToOutOfStock`.
                    uses: if offer.out_of_stock {
                        offer.max_uses
                    } else {
                        offer.uses
                    },
                    max_uses: offer.max_uses,
                    xp: offer.xp,
                    special_price_diff: offer.special_price_diff,
                    price_multiplier: offer.price_multiplier,
                    demand: offer.demand,
                })
                .collect(),
            level,
            xp,
            show_progress,
            can_restock,
        },
        ContainerPacket::Cursor { item } => NetworkEvent::CursorItem { item: stack(item) },
        ContainerPacket::PlayerInventory { slot, item } => NetworkEvent::PlayerInventorySlot {
            index: slot,
            item: stack(item),
        },
        ContainerPacket::Equipment { entity, slots } => NetworkEvent::EntityEquipment {
            entity_id: entity,
            slots: slots
                .into_iter()
                .map(|(slot, item)| Some((EquipmentSlot::from_byte(slot)?, stack(item))))
                .collect::<Option<_>>()?,
        },
    })
}
