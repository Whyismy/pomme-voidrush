//! `update_advancements`, decoded by pomme for every session. The icons are in
//! the wire version's item grammar ([`WireItems`]), and so is the rest but for
//! the versions translation puts into the native form.

use std::collections::HashMap;

use azalea_inventory::ItemStack;
use crossbeam_channel::Sender;
use pomme_protocol::codec::{DecodeResult, MAX_STRING_LENGTH, Reader};

use super::NetworkEvent;
use super::handler::send_ordered;
use super::item_codec::{self, WireItems};
use crate::chat_component::Component;
use crate::player::inventory::item_resource_name;
use crate::ui::text::format_component_spans;
use crate::ui::toast::{AdvancementData, AdvancementDisplay, AdvancementFrame, AdvancementsUpdate};

/// `DisplayInfo` flag bits.
const HAS_BACKGROUND: i32 = 1;
const SHOW_TOAST: i32 = 2;

/// The first version whose icons are `ItemStackTemplate`s, no whole stacks.
const V26_1: i32 = 775;
/// The first to send an advancement's position after it, shown or not.
const V26_3: i32 = 777;

/// Decodes an `update_advancements`; `None` for any other packet.
pub(super) fn handle_raw_advancements(
    packet_id: u32,
    payload: &[u8],
    event_tx: &Sender<NetworkEvent>,
) -> Option<DecodeResult<()>> {
    if packet_id != item_codec::item_packet_ids().update_advancements {
        return None;
    }
    let protocol = crate::version::session_protocol();
    Some(read_update(payload, protocol).map(|update| {
        send_ordered(event_tx, NetworkEvent::AdvancementsUpdate(Box::new(update)));
    }))
}

/// `ClientboundUpdateAdvancementsPacket.java:42-48`, from a server of
/// `protocol`.
pub(super) fn read_update(payload: &[u8], protocol: i32) -> DecodeResult<AdvancementsUpdate> {
    let mut r = Reader::new(payload);
    let reset = r.bool()?;
    let added = r.list(usize::MAX, |r| {
        Ok((string(r)?, read_advancement(r, protocol)?))
    })?;
    let removed = r.list(usize::MAX, string)?;
    let progress = r.list(usize::MAX, |r| Ok((string(r)?, read_progress(r)?)))?;
    let show_advancements = r.bool()?;
    r.ensure_eof()?;
    Ok(AdvancementsUpdate {
        reset,
        added,
        removed,
        progress,
        show_advancements,
    })
}

/// `Advancement.read` (`Advancement.java:85-86`): parent, display,
/// requirements, then the telemetry flag.
fn read_advancement(r: &mut Reader, protocol: i32) -> DecodeResult<AdvancementData> {
    let parent = if r.bool()? { Some(string(r)?) } else { None };
    let mut display = if r.bool()? {
        Some(read_display(r, protocol)?)
    } else {
        None
    };
    // AdvancementRequirements.java:27-29
    let requirements = r.list(usize::MAX, |r| r.list(usize::MAX, string))?;
    r.bool()?;
    if protocol >= V26_3 {
        let position = (r.f32()?, r.f32()?);
        if let Some(display) = &mut display {
            display.position = position;
        }
    }
    Ok(AdvancementData {
        parent,
        display,
        requirements,
    })
}

/// `DisplayInfo.fromNetwork` (`DisplayInfo.java:116-131`).
fn read_display(r: &mut Reader, protocol: i32) -> DecodeResult<AdvancementDisplay> {
    let title = read_text(r)?;
    let description = read_text(r)?;
    let items = WireItems::for_protocol(protocol);
    let icon = if protocol >= V26_1 {
        Some(items.codec().read_template(r)?)
    } else {
        items.codec().read_stack(r)?
    };
    let frame = match r.varint()? {
        0 => AdvancementFrame::Task,
        1 => AdvancementFrame::Challenge,
        2 => AdvancementFrame::Goal,
        _ => return Err(r.error("unknown advancement type")),
    };
    let flags = r.i32()?;
    let background = if flags & HAS_BACKGROUND != 0 {
        Some(string(r)?)
    } else {
        None
    };
    let position = if protocol >= V26_3 {
        (0.0, 0.0)
    } else {
        (r.f32()?, r.f32()?)
    };
    let icon_item = match icon.map(|icon| items.stack(icon)) {
        Some(ItemStack::Present(icon)) => Some(item_resource_name(icon.kind)),
        _ => None,
    };
    Ok(AdvancementDisplay {
        title: format_component_spans(&title, [1.0; 4]),
        description: format_component_spans(&description, [1.0; 4]),
        frame,
        show_toast: flags & SHOW_TOAST != 0,
        icon_item,
        background,
        position,
    })
}

/// `ComponentSerialization.TRUSTED_STREAM_CODEC`: a text component as NBT.
fn read_text(r: &mut Reader) -> DecodeResult<Component> {
    let nbt = r.nbt()?;
    super::chat::read_component(nbt, &mut 0).map_err(|_| r.error("invalid text component"))
}

/// `AdvancementProgress.fromNetwork`: each criterion and whether it's
/// obtained (`CriterionProgress.java:46-50`, a nullable instant).
fn read_progress(r: &mut Reader) -> DecodeResult<HashMap<String, bool>> {
    let criteria = r.list(usize::MAX, |r| {
        let name = string(r)?;
        let obtained = r.bool()?;
        if obtained {
            r.i64()?;
        }
        Ok((name, obtained))
    })?;
    Ok(criteria.into_iter().collect())
}

/// `FriendlyByteBuf.readUtf` / `readIdentifier`, both at the default limit.
fn string(r: &mut Reader) -> DecodeResult<String> {
    Ok(r.utf(MAX_STRING_LENGTH)?.to_owned())
}

#[cfg(test)]
mod tests {
    use pomme_protocol::version::NATIVE;
    use pomme_protocol::wire::{write_utf, write_varint};
    use pomme_protocol::{ClientRegistry, RegistryTable};

    use super::*;

    /// One advancement as a server of `protocol` sends it, with a display of
    /// `frame` and `flags` whose icon is an ender pearl, no background and the
    /// position (1.5, -2.0).
    fn payload(protocol: i32, frame: u8, flags: i32) -> Vec<u8> {
        let registries = RegistryTable::for_protocol(protocol).unwrap();
        let icon = registries.id_of(ClientRegistry::Item, "ender_pearl");
        let position = [1.5f32.to_be_bytes(), (-2.0f32).to_be_bytes()].concat();
        let mut p = vec![0, 1];
        write_utf(&mut p, "minecraft:a");
        p.extend([0, 1, 8, 0, 1, b't', 8, 0, 0]);
        if protocol >= V26_1 {
            write_varint(&mut p, icon.unwrap());
            p.push(1);
        } else {
            p.push(1);
            write_varint(&mut p, icon.unwrap());
        }
        p.extend([0, 0, frame]);
        p.extend(flags.to_be_bytes());
        if protocol < V26_3 {
            p.extend(&position);
        }
        // No requirements, no telemetry.
        p.extend([0, 0]);
        if protocol >= V26_3 {
            p.extend(&position);
        }
        // Nothing removed or progressed.
        p.extend([0, 0, 1]);
        p
    }

    fn native(payload: &[u8]) -> DecodeResult<AdvancementsUpdate> {
        read_update(payload, NATIVE.protocol)
    }

    #[test]
    fn every_versions_form_reads_alike() {
        for protocol in [774, 775, 776, 777] {
            let update = read_update(&payload(protocol, 2, 2), protocol).unwrap();
            let display = update.added[0].1.display.as_ref().unwrap();
            assert_eq!(display.icon_item.as_deref(), Some("ender_pearl"));
            assert_eq!(display.position, (1.5, -2.0), "{protocol}");
            assert!(display.show_toast);
            assert!(matches!(display.frame, AdvancementFrame::Goal));
        }
    }

    /// 26.3 tells the position of an advancement without a display too.
    #[test]
    fn an_advancement_without_a_display_still_has_a_place() {
        let mut p = vec![0, 1];
        write_utf(&mut p, "minecraft:a");
        p.extend([0, 0, 0, 0]);
        p.extend([0; 8]);
        p.extend([0, 0, 1]);
        let update = read_update(&p, 777).unwrap();
        assert!(update.added[0].1.display.is_none());
        assert!(update.show_advancements);
    }

    #[test]
    fn hidden_displays_without_toasts() {
        let update = native(&payload(NATIVE.protocol, 1, 4)).unwrap();
        let display = update.added[0].1.display.as_ref().unwrap();
        assert!(!display.show_toast);
        assert!(matches!(display.frame, AdvancementFrame::Challenge));
        assert!(update.show_advancements);
    }

    #[test]
    fn rejects_unknown_frames_and_trailing_bytes() {
        let unknown = payload(NATIVE.protocol, 3, 0);
        assert_eq!(
            native(&unknown).map_err(|e| e.what).err(),
            Some("unknown advancement type")
        );
        let mut long = payload(NATIVE.protocol, 0, 0);
        long.push(0);
        assert_eq!(
            native(&long).map_err(|e| e.what).err(),
            Some("trailing bytes")
        );
    }
}
