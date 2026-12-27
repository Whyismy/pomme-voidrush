use azalea_protocol::packets::game::ServerboundGamePacket;
use tokio::sync::mpsc;

use super::commands::CommandTree;
use crate::recipe::{RecipeBookType, RecipeDisplayId};

/// An outbound game packet: either an azalea-serialized packet or bytes
/// pre-encoded by `net::wire` (varint packet id + body), or chat work the
/// network loop signs and tracks. Chat shares the queue so it applies in
/// game-thread order, like vanilla's single-threaded `ClientPacketListener`.
pub enum Outbound {
    Packet(Box<ServerboundGamePacket>),
    Raw(Vec<u8>),
    /// A click on an entity, which wire versions tell differently.
    EntityClick(EntityClick),
    ChatInput(ChatInput),
    /// Vanilla `handleLogin`'s chat reset.
    ChatLogin {
        online_mode: bool,
    },
    ChatMark(Box<ChatMark>),
    /// A dialog or chat `custom` click, encoded for whichever phase the
    /// connection is in when it goes out.
    CustomClick {
        id: String,
        payload: Option<simdnbt::owned::NbtTag>,
    },
    /// What became of a pushed resource pack, in either phase.
    ResourcePack {
        id: uuid::Uuid,
        status: PackStatus,
    },
    /// The player accepted the server's code of conduct.
    AcceptCodeOfConduct,
    /// Tells the server of the chat read so far.
    ChatAck,
    /// The game has let go of its level, for the server to configure it anew.
    LevelLeft,
    /// Starts or stops the harness recording what is written.
    #[cfg(feature = "test-harness")]
    Trace(bool),
}

/// Typed chat, or a command with its leading `/`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChatInput {
    pub text: String,
    /// The arguments of a command that are to be signed, by name.
    pub signed: Vec<(String, String)>,
}

impl ChatInput {
    /// Reads a command by those of `tree`, for a player who may use
    /// `selectors` or may not.
    pub fn new(text: String, tree: &CommandTree, selectors: bool) -> Self {
        let signed = text
            .strip_prefix('/')
            .map(|command| tree.signable_arguments(command, selectors));
        Self {
            signed: signed.unwrap_or_default(),
            text,
        }
    }
}

/// `ServerboundResourcePackPacket.Action`, by its wire id. Azalea's lacks
/// `Downloaded`, which shifts every id after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackStatus {
    SuccessfullyLoaded,
    Declined,
    FailedDownload,
    Accepted,
    Downloaded,
    InvalidUrl,
    FailedReload,
    Discarded,
}

/// Vanilla `MultiPlayerGameMode.attack`, and `interactAt` with `interact`.
/// `sneaking` is the packet's `usingSecondaryAction`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EntityClick {
    Attack {
        entity_id: i32,
        sneaking: bool,
    },
    Interact {
        entity_id: i32,
        /// 0 main, 1 off.
        hand: u32,
        /// The hit point from the entity's position.
        location: glam::DVec3,
        sneaking: bool,
        /// `interactAt` consumed the click, so no `interact` follows it.
        at: bool,
    },
}

impl EntityClick {
    /// The native packet.
    pub fn encode(&self) -> Vec<u8> {
        match *self {
            Self::Attack { entity_id, .. } => pomme_protocol::wire::encode_attack(entity_id),
            Self::Interact {
                entity_id,
                hand,
                location,
                sneaking,
                ..
            } => pomme_protocol::wire::encode_interact(entity_id, hand, location, sneaking),
        }
    }
}

/// A `LastSeenMessagesTracker` update, recorded by the chat UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatMark {
    Processed { signature: [u8; 256], shown: bool },
    Deleted { signature: [u8; 256] },
}

pub struct PacketSender {
    tx: mpsc::UnboundedSender<Outbound>,
}

impl PacketSender {
    pub fn new(tx: mpsc::UnboundedSender<Outbound>) -> Self {
        Self { tx }
    }

    pub fn send(&self, packet: ServerboundGamePacket) {
        self.queue(Outbound::Packet(Box::new(packet)));
    }

    pub fn send_raw(&self, bytes: Vec<u8>) {
        self.queue(Outbound::Raw(bytes));
    }

    pub fn click_entity(&self, click: EntityClick) {
        self.queue(Outbound::EntityClick(click));
    }

    pub fn send_chat(&self, input: ChatInput) {
        if crate::frame_log::handle_chat(&input.text) {
            return;
        }
        self.queue(Outbound::ChatInput(input));
    }

    pub fn chat_login(&self, online_mode: bool) {
        self.queue(Outbound::ChatLogin { online_mode });
    }

    pub fn mark_chat(&self, mark: ChatMark) {
        self.queue(Outbound::ChatMark(Box::new(mark)));
    }

    pub fn pack_status(&self, id: uuid::Uuid, status: PackStatus) {
        self.queue(Outbound::ResourcePack { id, status });
    }

    pub fn accept_code_of_conduct(&self) {
        self.queue(Outbound::AcceptCodeOfConduct);
    }

    pub fn chat_ack(&self) {
        self.queue(Outbound::ChatAck);
    }

    pub fn level_left(&self) {
        self.queue(Outbound::LevelLeft);
    }

    #[cfg(feature = "test-harness")]
    pub fn trace(&self, on: bool) {
        self.queue(Outbound::Trace(on));
    }

    pub fn send_custom_click(&self, id: String, payload: Option<simdnbt::owned::NbtTag>) {
        self.queue(Outbound::CustomClick { id, payload });
    }

    /// Queue a post-1.21.2 recipe placement using Pomme's native wire model.
    /// Older supported protocols use resource-location recipe ids instead of
    /// `RecipeDisplayId`; Pomme intentionally does not synthesize a mapping
    /// for recipe data it cannot receive yet.
    pub fn place_recipe(
        &self,
        container_id: i32,
        recipe_display_id: RecipeDisplayId,
        use_max_items: bool,
    ) -> bool {
        if crate::version::session_protocol() < 768 {
            tracing::warn!(
                protocol = crate::version::session_protocol(),
                "recipe placement is unavailable on pre-1.21.2 recipe protocol"
            );
            return false;
        }
        self.send_raw(pomme_protocol::wire::encode_place_recipe(
            container_id,
            recipe_display_id,
            use_max_items,
        ));
        true
    }

    pub fn recipe_book_change_settings(
        &self,
        kind: RecipeBookType,
        open: bool,
        filtering: bool,
    ) -> bool {
        let kind = match kind {
            RecipeBookType::Crafting => pomme_protocol::wire::RecipeBookType::Crafting,
            RecipeBookType::Furnace => pomme_protocol::wire::RecipeBookType::Furnace,
            RecipeBookType::BlastFurnace => pomme_protocol::wire::RecipeBookType::BlastFurnace,
            RecipeBookType::Smoker => pomme_protocol::wire::RecipeBookType::Smoker,
        };
        self.send_raw(pomme_protocol::wire::encode_recipe_book_change_settings(
            kind, open, filtering,
        ));
        true
    }

    pub fn recipe_book_seen_recipe(&self, recipe_display_id: RecipeDisplayId) -> bool {
        if crate::version::session_protocol() < 768 {
            tracing::warn!(
                protocol = crate::version::session_protocol(),
                "recipe-book seen action is unavailable on pre-1.21.2 recipe protocol"
            );
            return false;
        }
        self.send_raw(pomme_protocol::wire::encode_recipe_book_seen_recipe(
            recipe_display_id,
        ));
        true
    }

    pub(crate) fn queue(&self, out: Outbound) {
        if let Err(e) = self.tx.send(out) {
            tracing::error!("Failed to queue outbound packet: {e}");
        }
    }
}
