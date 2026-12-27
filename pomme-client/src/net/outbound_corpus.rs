//! Every packet the client sends, as a server of a given version gets it, for
//! that version's own code to read (`tools/vanilla-oracle`): a layout of ours
//! that only looks right would get the player kicked.

use std::fmt::Write as _;

use azalea_core::position::{BlockPos, Vec3};
use azalea_core::registry_holder::RegistryHolder;
use azalea_inventory::ItemStack;
use azalea_inventory::operations::ClickType;
use azalea_protocol::common::client_information::ClientInformation;
use azalea_protocol::common::movements::MoveFlags;
use azalea_protocol::packets::ClientIntention;
use azalea_protocol::packets::config::{self, ServerboundConfigPacket as Config};
use azalea_protocol::packets::game::{self, ServerboundGamePacket as Game};
use azalea_protocol::packets::handshake::ServerboundHandshakePacket;
use azalea_protocol::packets::handshake::s_intention::ServerboundIntention;
use azalea_protocol::packets::login::{self, ServerboundLoginPacket as Login};
use azalea_protocol::packets::status::{self, ServerboundStatusPacket as Status};
use glam::dvec3;
use pomme_protocol::{Phase, wire};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::NetworkEvent;
use super::chat_security::ChatSender;
use super::connection::{custom_click_frame, outbound_frame, serialize_frame};
use super::item_codec::{ContainerClick, WireItems};
use super::sender::{ChatInput, ChatMark, EntityClick, Outbound, PacketSender};
use super::translate::Translation;
use super::wire_corpus::Session;
use crate::recipe::RecipeBookType;

/// The frames of one connection, as they go out.
struct Sent {
    translation: Option<Translation>,
    chat: ChatSender,
    /// `phase name hex`, a line each.
    lines: String,
}

impl Sent {
    fn new(protocol: i32) -> Self {
        let account = Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
        Self {
            translation: Translation::for_protocol(protocol),
            chat: ChatSender::new(account, account, None, mpsc::unbounded_channel().0),
            lines: String::new(),
        }
    }

    fn line(&mut self, phase: &str, name: &str, frame: &[u8]) {
        let _ = write!(self.lines, "{phase} {name} ");
        for byte in frame {
            let _ = write!(self.lines, "{byte:02x}");
        }
        self.lines.push('\n');
    }

    /// As `connection::write_outbound` sends it. `None` where the wire
    /// version has no such packet.
    fn frames(&mut self, out: Outbound) -> Vec<Vec<u8>> {
        let translation = self.translation.as_ref();
        if let Outbound::EntityClick(click) = &out
            && let Some(frames) = translation.and_then(|t| t.entity_click_frames(click))
        {
            return frames;
        }
        let Some(frame) = outbound_frame(out, translation, &mut self.chat).unwrap() else {
            return Vec::new();
        };
        match translation {
            Some(t) if t.translates_outbound() => t.translate_outbound_game_frame(frame),
            _ => vec![frame],
        }
    }

    fn out(&mut self, name: &str, out: Outbound) {
        let frames = self.frames(out);
        if frames.is_empty() {
            let _ = writeln!(self.lines, "play {name} !nothing goes out");
        }
        for frame in frames {
            self.line("play", name, &frame);
        }
    }

    fn game(&mut self, name: &str, packet: Game) {
        self.out(name, Outbound::Packet(Box::new(packet)));
    }

    fn raw(&mut self, name: &str, frame: Vec<u8>) {
        self.out(name, Outbound::Raw(frame));
    }

    fn config(&mut self, name: &str, packet: &Config) {
        self.config_frame(name, serialize_frame(packet).unwrap());
    }

    fn config_frame(&mut self, name: &str, frame: Vec<u8>) {
        let frame = match self.translation.as_ref().filter(|t| t.translates_config()) {
            Some(t) => t.translate_outbound_config_frame(frame),
            None => Some(frame),
        };
        match frame {
            Some(frame) => self.line("configuration", name, &frame),
            None => {
                let _ = writeln!(self.lines, "configuration {name} !nothing goes out");
            }
        }
    }
}

/// An RSA key's public half, which a chat session has to hold.
const PUBLIC_KEY: &str = concat!(
    "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAvA493CZDbH5qiY0hGXlAu81M2IM76wyo",
    "EA/qz9GpWLIwERgMx19FJ2B8XdGFwd0dWQhKzQcsnDSW7n0ljIgTkM9Ucis3BIzYrDaQ2V1wxIVu",
    "CEnHVIJYuSqLHeNw3060auhHPCrV5ewDGtJyx2vI7x8ACDaTJo4G2KgmBSG/6Hy7fQ3v9znnVZ7d",
    "va5I1cNXw0xmackHZkZ8gXWuRs/Pu4njs76I57KNzOIVqlGLub01XMO0nHwvhFRsRIbvH78d9oOy",
    "PauIi6UjRQK4XnYSf8SHtpt2NUzKq4AZ5Ct9sfDLN+zzD2S3GsvaM7clhdctAeDlkQknlU/Cr3Wv",
    "lvpOwQIDAQAB",
);

/// One of every packet, with the fields that tell their order and width
/// apart.
fn packets(protocol: i32, sent: &mut Sent) {
    before_play(protocol, sent);
    moves(sent);
    actions(protocol, sent);
    chat(sent);
    screens(sent);
    creative_screens(sent);
}

fn before_play(protocol: i32, sent: &mut Sent) {
    let handshake = |protocol_version, intention| {
        serialize_frame(&ServerboundHandshakePacket::Intention(
            ServerboundIntention {
                protocol_version,
                hostname: "play.example.net".into(),
                port: 25565,
                intention,
            },
        ))
        .unwrap()
    };
    sent.line(
        "handshake",
        "status",
        &handshake(-1, ClientIntention::Status),
    );
    sent.line(
        "handshake",
        "login",
        &handshake(protocol, ClientIntention::Login),
    );
    let transfer = handshake(protocol, ClientIntention::Transfer);
    sent.line("handshake", "transfer", &transfer);
    let status = Status::StatusRequest(status::s_status_request::ServerboundStatusRequest {});
    sent.line(
        "status",
        "status_request",
        &serialize_frame(&status).unwrap(),
    );
    let ping = Status::PingRequest(status::s_ping_request::ServerboundPingRequest { time: 77 });
    sent.line("status", "ping_request", &serialize_frame(&ping).unwrap());

    let hello = serialize_frame(&Login::Hello(login::s_hello::ServerboundHello {
        name: "Tester".into(),
        profile_id: Uuid::from_u128(5),
    }))
    .unwrap();
    let hello = match &sent.translation {
        Some(t) => t.translate_outbound_login_frame(hello),
        None => hello,
    };
    sent.line("login", "hello", &hello);
    let logins = [
        (
            "key",
            Login::Key(login::s_key::ServerboundKey {
                key_bytes: vec![1; 128],
                encrypted_challenge: vec![2; 128],
            }),
        ),
        (
            "login_acknowledged",
            Login::LoginAcknowledged(login::s_login_acknowledged::ServerboundLoginAcknowledged {}),
        ),
        (
            "cookie_response",
            Login::CookieResponse(login::s_cookie_response::ServerboundCookieResponse {
                key: "a:b".into(),
                payload: Some(vec![1, 2, 3]),
            }),
        ),
        (
            "cookie_response",
            Login::CookieResponse(login::s_cookie_response::ServerboundCookieResponse {
                key: "a:b".into(),
                payload: None,
            }),
        ),
    ];
    for (name, packet) in logins {
        sent.line("login", name, &serialize_frame(&packet).unwrap());
    }

    use config::s_resource_pack::Action as Pack;
    let pack = |action| {
        Config::ResourcePack(config::s_resource_pack::ServerboundResourcePack {
            id: Uuid::from_u128(9),
            action,
        })
    };
    let configs = [
        (
            "brand",
            Config::CustomPayload(config::s_custom_payload::ServerboundCustomPayload {
                identifier: "minecraft:brand".into(),
                data: super::brand_payload().into(),
            }),
        ),
        (
            "client_information",
            Config::ClientInformation(config::s_client_information::ServerboundClientInformation {
                information: information(),
            }),
        ),
        (
            "keep_alive",
            Config::KeepAlive(config::s_keep_alive::ServerboundKeepAlive { id: u64::MAX - 1 }),
        ),
        (
            "pong",
            Config::Pong(config::s_pong::ServerboundPong { id: 0x8000_0001 }),
        ),
        (
            "select_known_packs",
            Config::SelectKnownPacks(config::s_select_known_packs::ServerboundSelectKnownPacks {
                known_packs: vec![config::s_select_known_packs::KnownPack {
                    namespace: "minecraft".into(),
                    id: "core".into(),
                    version: "26.3".into(),
                }],
            }),
        ),
        (
            "finish_configuration",
            Config::FinishConfiguration(
                config::s_finish_configuration::ServerboundFinishConfiguration {},
            ),
        ),
        (
            "cookie_response",
            Config::CookieResponse(config::s_cookie_response::ServerboundCookieResponse {
                key: "a:b".into(),
                payload: Some(vec![4, 5]),
            }),
        ),
        ("resource_pack", pack(Pack::Accepted)),
        ("resource_pack", pack(Pack::SuccessfullyLoaded)),
        ("resource_pack", pack(Pack::Discarded)),
    ];
    for (name, packet) in &configs {
        sent.config(name, packet);
    }
    for payload in [None, Some(simdnbt::owned::NbtTag::String("x".into()))] {
        if let Some(frame) = custom_click_frame(Phase::Configuration, "a:b", payload.as_ref()) {
            sent.config_frame("custom_click_action", frame);
        }
    }
}

fn information() -> ClientInformation {
    let skin = crate::ui::menu::SkinOptions {
        main_hand_right: false,
        cape: false,
        ..Default::default()
    };
    let options = super::ClientOptions {
        skin,
        ..Default::default()
    };
    super::client_information(12, &options)
}

fn moves(sent: &mut Sent) {
    let pos = Vec3::new(1.5, -60.25, 3.0e6);
    let look = azalea_entity::LookDirection::new(-190.5, 45.25);
    let flags = |on_ground, horizontal_collision| MoveFlags {
        on_ground,
        horizontal_collision,
    };
    sent.game(
        "move_player_pos",
        Game::MovePlayerPos(game::ServerboundMovePlayerPos {
            pos,
            flags: flags(true, false),
        }),
    );
    sent.game(
        "move_player_pos_rot",
        Game::MovePlayerPosRot(game::ServerboundMovePlayerPosRot {
            pos,
            look_direction: look,
            flags: flags(false, true),
        }),
    );
    sent.game(
        "move_player_rot",
        Game::MovePlayerRot(game::ServerboundMovePlayerRot {
            look_direction: look,
            flags: flags(true, true),
        }),
    );
    sent.game(
        "move_player_status_only",
        Game::MovePlayerStatusOnly(game::ServerboundMovePlayerStatusOnly {
            flags: flags(false, false),
        }),
    );
    // `apply_position`'s pair, which 26.3 has as one.
    let accept = Game::AcceptTeleportation(
        game::s_accept_teleportation::ServerboundAcceptTeleportation { id: 300 },
    );
    let mut frames = sent.frames(Outbound::Packet(Box::new(accept)));
    frames.extend(
        sent.frames(Outbound::Packet(Box::new(Game::MovePlayerPosRot(
            game::ServerboundMovePlayerPosRot {
                pos,
                look_direction: look,
                flags: MoveFlags::default(),
            },
        )))),
    );
    for frame in frames {
        sent.line("play", "accept_teleportation", &frame);
    }
    sent.raw(
        "move_vehicle",
        wire::encode_move_vehicle(dvec3(1.5, -60.25, 3.0e6), -190.5, 45.25, true),
    );
    sent.raw("paddle_boat", wire::encode_paddle_boat(true, false));
    sent.game(
        "player_input",
        Game::PlayerInput(game::s_player_input::ServerboundPlayerInput {
            forward: true,
            backward: false,
            left: false,
            right: true,
            jump: false,
            shift: true,
            sprint: true,
        }),
    );
    use game::s_player_command::Action;
    for action in [
        Action::StopSleeping,
        Action::StartSprinting,
        Action::StopSprinting,
        Action::StartRidingJump,
        Action::StopRidingJump,
        Action::OpenInventory,
        Action::StartFallFlying,
    ] {
        sent.game(
            "player_command",
            Game::PlayerCommand(game::s_player_command::ServerboundPlayerCommand {
                id: azalea_core::entity_id::MinecraftEntityId(1234),
                action,
                data: 90,
            }),
        );
    }
    for is_flying in [true, false] {
        sent.game(
            "player_abilities",
            Game::PlayerAbilities(game::s_player_abilities::ServerboundPlayerAbilities {
                is_flying,
            }),
        );
    }
    sent.game(
        "client_tick_end",
        Game::ClientTickEnd(game::s_client_tick_end::ServerboundClientTickEnd),
    );
    sent.game(
        "player_loaded",
        Game::PlayerLoaded(game::s_player_loaded::ServerboundPlayerLoaded),
    );
}

fn actions(protocol: i32, sent: &mut Sent) {
    use azalea_core::direction::Direction;
    use game::s_interact::InteractionHand;
    use game::s_player_action::Action;
    let pos = BlockPos::new(-12, -60, 34);
    for (action, direction) in [
        (Action::StartDestroyBlock, Direction::Up),
        (Action::AbortDestroyBlock, Direction::Down),
        (Action::StopDestroyBlock, Direction::North),
        (Action::DropAllItems, Direction::South),
        (Action::DropItem, Direction::West),
        (Action::ReleaseUseItem, Direction::East),
        (Action::SwapItemWithOffhand, Direction::Down),
    ] {
        sent.game(
            "player_action",
            Game::PlayerAction(game::s_player_action::ServerboundPlayerAction {
                action,
                pos,
                direction,
                seq: 300,
            }),
        );
    }
    sent.raw("player_action/stab", wire::encode_stab());
    if protocol >= 777 {
        sent.raw(
            "player_action/change_destroy_direction",
            wire::encode_change_destroy_direction([-12, -60, 34], 5),
        );
    }
    for hand in [InteractionHand::MainHand, InteractionHand::OffHand] {
        // 26.3 has only `punch`, which is the main hand's.
        if protocol < 777 || hand == InteractionHand::MainHand {
            sent.game(
                "swing",
                Game::Swing(game::s_swing::ServerboundSwing { hand }),
            );
        }
        sent.game(
            "use_item",
            Game::UseItem(game::s_use_item::ServerboundUseItem {
                hand,
                seq: 301,
                y_rot: -190.5,
                x_rot: 45.25,
            }),
        );
        sent.game(
            "use_item_on",
            Game::UseItemOn(game::s_use_item_on::ServerboundUseItemOn {
                hand,
                block_hit: game::s_use_item_on::BlockHit {
                    block_pos: pos,
                    direction: Direction::East,
                    location: Vec3::new(-11.0, -59.5, 34.25),
                    inside: hand == InteractionHand::OffHand,
                    world_border: false,
                },
                seq: 302,
            }),
        );
    }
    sent.out(
        "attack",
        Outbound::EntityClick(EntityClick::Attack {
            entity_id: 1234,
            sneaking: true,
        }),
    );
    for at in [true, false] {
        sent.out(
            "interact",
            Outbound::EntityClick(EntityClick::Interact {
                entity_id: 1234,
                hand: 1,
                location: dvec3(0.25, 1.5, -0.125),
                sneaking: true,
                at,
            }),
        );
    }
    if protocol >= 775 {
        sent.raw(
            "spectator_action",
            wire::encode_spectator_action(Some(1234)),
        );
        sent.raw("spectator_action/air", wire::encode_spectator_action(None));
    }
    sent.raw(
        "pick_item_from_block",
        wire::encode_pick_item_from_block(-12, -60, 34, true),
    );
    sent.raw(
        "pick_item_from_entity",
        wire::encode_pick_item_from_entity(1234, false),
    );
    sent.game(
        "set_carried_item",
        Game::SetCarriedItem(game::s_set_carried_item::ServerboundSetCarriedItem { slot: 8 }),
    );
    sent.game(
        "teleport_to_entity",
        Game::TeleportToEntity(game::s_teleport_to_entity::ServerboundTeleportToEntity {
            uuid: Uuid::from_u128(6),
        }),
    );
    use azalea_core::game_type::GameMode;
    for mode in [
        GameMode::Survival,
        GameMode::Creative,
        GameMode::Adventure,
        GameMode::Spectator,
    ] {
        sent.game(
            "change_game_mode",
            Game::ChangeGameMode(game::s_change_game_mode::ServerboundChangeGameMode { mode }),
        );
    }
    use game::s_client_command::Action as Command;
    for action in [
        Command::PerformRespawn,
        Command::RequestStats,
        Command::RequestGameruleValues,
    ] {
        if action == Command::RequestGameruleValues && protocol < 775 {
            continue;
        }
        sent.game(
            "client_command",
            Game::ClientCommand(game::s_client_command::ServerboundClientCommand { action }),
        );
    }
    sent.game(
        "client_information",
        Game::ClientInformation(game::s_client_information::ServerboundClientInformation {
            client_information: information(),
        }),
    );
    sent.game(
        "keep_alive",
        Game::KeepAlive(game::s_keep_alive::ServerboundKeepAlive { id: u64::MAX - 1 }),
    );
    sent.game(
        "pong",
        Game::Pong(game::s_pong::ServerboundPong { id: 0x8000_0001 }),
    );
    sent.game(
        "chunk_batch_received",
        Game::ChunkBatchReceived(
            game::s_chunk_batch_received::ServerboundChunkBatchReceived {
                desired_chunks_per_tick: 9.5,
            },
        ),
    );
    sent.game(
        "configuration_acknowledged",
        Game::ConfigurationAcknowledged(
            game::s_configuration_acknowledged::ServerboundConfigurationAcknowledged,
        ),
    );
    sent.game(
        "cookie_response",
        Game::CookieResponse(game::s_cookie_response::ServerboundCookieResponse {
            key: "a:b".into(),
            payload: Some(vec![1, 2]),
        }),
    );
    sent.game(
        "brand",
        Game::CustomPayload(game::s_custom_payload::ServerboundCustomPayload {
            identifier: "minecraft:brand".into(),
            data: super::brand_payload().into(),
        }),
    );
    use game::s_resource_pack::Action as Pack;
    for action in [
        Pack::SuccessfullyLoaded,
        Pack::Declined,
        Pack::FailedDownload,
        Pack::Accepted,
        Pack::InvalidUrl,
        Pack::FailedReload,
        Pack::Discarded,
    ] {
        sent.game(
            "resource_pack",
            Game::ResourcePack(game::s_resource_pack::ServerboundResourcePack {
                id: Uuid::from_u128(9),
                action,
            }),
        );
    }
}

fn chat(sent: &mut Sent) {
    let typed = |text: &str, signed: &[(&str, &str)]| {
        let signed = signed
            .iter()
            .map(|(name, text)| ((*name).into(), (*text).into()));
        Outbound::ChatInput(ChatInput {
            text: text.into(),
            signed: signed.collect(),
        })
    };
    sent.out("chat", typed("hello \u{e9}\u{1f600}", &[]));
    sent.out("chat_command", typed("/time set day", &[]));
    sent.out(
        "chat_command_signed/no_key",
        typed("/say hello there", &[("message", "hello there")]),
    );
    // Enough seen messages that an acknowledgement goes out on its own.
    for i in 0..65u8 {
        let mark = ChatMark::Processed {
            signature: [i; 256],
            shown: true,
        };
        let frames = sent.frames(Outbound::ChatMark(Box::new(mark)));
        for frame in frames {
            sent.line("play", "chat_ack", &frame);
        }
    }
    sent.out("chat/seen", typed("seen", &[]));
    let update = super::chat_security::LastSeenUpdate {
        offset: 3,
        acknowledged: [0xff, 0x01, 0x08],
        checksum: 7,
        last_seen: Vec::new(),
    };
    sent.raw(
        "chat/signed",
        super::chat::encode_outbound_message("signed", 1234, -5, Some(&[7; 256]), &update),
    );
    sent.raw(
        "chat_command_signed",
        super::chat::encode_outbound_signed_command(
            "msg a hello there",
            1234,
            -5,
            &[("message".into(), [8; 256])],
            &update,
        ),
    );
    let key = {
        use base64::Engine;
        let der = base64::engine::general_purpose::STANDARD.decode(PUBLIC_KEY);
        der.unwrap()
    };
    sent.raw(
        "chat_session_update",
        super::chat::encode_chat_session_update(Uuid::from_u128(7), 1234, &key, &[4; 512]),
    );
    sent.game(
        "command_suggestion",
        Game::CommandSuggestion(game::s_command_suggestion::ServerboundCommandSuggestion {
            id: 300,
            command: "/ti".into(),
        }),
    );
    for payload in [
        None,
        Some(simdnbt::owned::NbtTag::String("x".into())),
        Some(simdnbt::owned::NbtTag::Compound(
            simdnbt::owned::NbtCompound::from_values(vec![(
                "a".into(),
                simdnbt::owned::NbtTag::Int(5),
            )]),
        )),
    ] {
        let id = "a:b".into();
        sent.out("custom_click_action", Outbound::CustomClick { id, payload });
    }
}

fn screens(sent: &mut Sent) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let sender = PacketSender::new(tx);
    sender.place_recipe(3, 300, true);
    sender.recipe_book_change_settings(RecipeBookType::Smoker, true, false);
    sender.recipe_book_seen_recipe(301);
    for name in [
        "place_recipe",
        "recipe_book_change_settings",
        "recipe_book_seen_recipe",
    ] {
        if let Ok(out) = rx.try_recv() {
            sent.out(name, out);
        }
    }
    for (slot, input, button) in [
        (36, ClickType::Pickup, 0),
        (-999, ClickType::QuickCraft, 4),
        (5, ClickType::Swap, 40),
        (5, ClickType::Throw, 1),
        (9, ClickType::QuickMove, 0),
        (9, ClickType::Clone, 2),
        (9, ClickType::PickupAll, 0),
    ] {
        let click = ContainerClick {
            container_id: 101,
            state_id: 300,
            slot,
            button,
            input,
            changed: &[(9, ItemStack::Empty)],
            carried: &ItemStack::Empty,
        };
        let frame =
            WireItems::of_session().container_click_frame(&click, &RegistryHolder::default());
        sent.raw("container_click", frame);
    }
    sent.game(
        "container_close",
        Game::ContainerClose(game::s_container_close::ServerboundContainerClose {
            container_id: 101,
        }),
    );
    sent.game(
        "container_button_click",
        Game::ContainerButtonClick(
            game::s_container_button_click::ServerboundContainerButtonClick {
                container_id: 101,
                button_id: 300,
            },
        ),
    );
    sent.game(
        "container_slot_state_changed",
        Game::ContainerSlotStateChanged(
            game::s_container_slot_state_changed::ServerboundContainerSlotStateChanged {
                slot_id: 4,
                container_id: 101,
                new_state: true,
            },
        ),
    );
    for selected in [2, u32::MAX] {
        sent.game(
            "bundle_item_selected",
            Game::BundleItemSelected(
                game::s_bundle_item_selected::ServerboundBundleItemSelected {
                    slot_id: 36,
                    selected_item_index: selected,
                },
            ),
        );
    }
    sent.game(
        "rename_item",
        Game::RenameItem(game::s_rename_item::ServerboundRenameItem {
            name: "Named \u{e9}".into(),
        }),
    );
    sent.game(
        "select_trade",
        Game::SelectTrade(game::s_select_trade::ServerboundSelectTrade { item: 5 }),
    );
    for (primary, secondary) in [(Some(0), Some(9)), (Some(4), None), (None, None)] {
        sent.game(
            "set_beacon",
            Game::SetBeacon(game::s_set_beacon::ServerboundSetBeacon { primary, secondary }),
        );
    }
    for title in [None, Some("Title".to_owned())] {
        sent.game(
            "edit_book",
            Game::EditBook(game::s_edit_book::ServerboundEditBook {
                slot: 40,
                pages: vec!["one".into(), "two \u{e9}".into()],
                title,
            }),
        );
    }
    for is_front_text in [true, false] {
        sent.game(
            "sign_update",
            Game::SignUpdate(game::s_sign_update::ServerboundSignUpdate {
                pos: BlockPos::new(-12, -60, 34),
                is_front_text,
                lines: ["a".into(), "".into(), "c \u{e9}".into(), "d".into()],
            }),
        );
    }
    use game::s_seen_advancements::{Action, ServerboundSeenAdvancements};
    for (action, tab) in [
        (Action::OpenedTab, Some("minecraft:story/root".into())),
        (Action::ClosedScreen, None),
    ] {
        sent.game(
            "seen_advancements",
            Game::SeenAdvancements(ServerboundSeenAdvancements { action, tab }),
        );
    }
}

fn creative_screens(sent: &mut Sent) {
    let pos = BlockPos::new(-12, -60, 34);
    use game::s_set_command_block::Mode;
    for (mode, flag) in [(Mode::Sequence, 0), (Mode::Auto, 1), (Mode::Redstone, 2)] {
        sent.game(
            "set_command_block",
            Game::SetCommandBlock(game::s_set_command_block::ServerboundSetCommandBlock {
                pos,
                command: "say hi".into(),
                mode,
                track_output: flag == 0,
                conditional: flag == 1,
                automatic: flag == 2,
            }),
        );
    }
    for joint in ["rollable", "aligned"] {
        sent.game(
            "set_jigsaw_block",
            Game::SetJigsawBlock(game::s_set_jigsaw_block::ServerboundSetJigsawBlock {
                pos,
                name: "a:name".into(),
                target: "a:target".into(),
                pool: "a:pool".into(),
                final_state: "minecraft:air".into(),
                joint: joint.into(),
                selection_priority: 3,
                placement_priority: -4,
            }),
        );
    }
    sent.game(
        "jigsaw_generate",
        Game::JigsawGenerate(game::s_jigsaw_generate::ServerboundJigsawGenerate {
            pos,
            levels: 7,
            keep_jigsaws: true,
        }),
    );
    for update in 0..4 {
        sent.raw(
            "set_structure_block",
            wire::encode_set_structure_block(&wire::StructureBlockUpdate {
                pos: (-12, -60, 34),
                update,
                mode: update,
                name: "a:house",
                offset: [-1, 2, -3],
                size: [4, 5, 6],
                mirror: 1,
                rotation: 3,
                data: "meta",
                integrity: 0.75,
                seed: -9,
                ignore_entities: update == 0,
                show_air: update == 1,
                show_bounding_box: update == 2,
                strict: update == 3,
            }),
        );
    }
}

/// The stacks the server sent, sent back: into a creative slot, and carried
/// through a click, which tells of them by hashes.
fn stacks(protocol: i32, received: &str, sent: &mut Sent) {
    let translation = Translation::for_protocol(protocol);
    let mut session = Session::new(protocol);
    for line in received.lines() {
        let mut parts = line.splitn(3, ' ');
        let (phase, name, hex) = (
            parts.next().unwrap(),
            parts.next().unwrap(),
            parts.next().unwrap(),
        );
        let frame: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        if phase == "configuration" {
            if let Err(e) = session.config(translation.as_ref(), &frame) {
                let _ = writeln!(sent.lines, "configuration {name} !not read: {e}");
            }
            continue;
        }
        let item = match session.game(translation.as_ref(), &frame) {
            Ok(()) => session.events_rx.try_iter().find_map(|event| match event {
                NetworkEvent::ContainerSlot { item, .. } => Some(item),
                _ => None,
            }),
            Err(e) => {
                let _ = writeln!(sent.lines, "play {name} !not read: {e}");
                continue;
            }
        };
        let item: ItemStack = item.expect("a container_set_slot sets a slot");
        let click = ContainerClick {
            container_id: 0,
            state_id: 1,
            slot: 36,
            button: 0,
            input: ClickType::Pickup,
            changed: &[],
            carried: &item,
        };
        let click = WireItems::of_session().container_click_frame(&click, &session.registries);
        sent.game(
            name,
            Game::SetCreativeModeSlot(
                game::s_set_creative_mode_slot::ServerboundSetCreativeModeSlot {
                    slot_num: 36,
                    item_stack: item,
                },
            ),
        );
        sent.raw(name, click);
    }
}

/// Writes what the client sends at wire protocol `POMME_PROTOCOL` to
/// `POMME_OUT`: every packet, and every stack of `POMME_IN`, which
/// `PacketCheck stacks` wrote.
#[test]
#[ignore = "feeds tools/vanilla-oracle, which needs the game's own code"]
fn write_outbound_corpus() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is set"));
    let protocol = var("POMME_PROTOCOL").parse().unwrap();
    crate::version::set_session_protocol(protocol);
    let mut sent = Sent::new(protocol);
    packets(protocol, &mut sent);
    let received = std::fs::read_to_string(var("POMME_IN")).unwrap();
    stacks(protocol, &received, &mut sent);
    std::fs::write(var("POMME_OUT"), sent.lines).unwrap();
}
