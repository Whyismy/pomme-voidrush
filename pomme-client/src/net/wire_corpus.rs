//! Replays what each tested version's vanilla server sent during
//! `world/join` (`wire-fixtures/<version>/world/join.bin`, recorded by
//! `just wire-fixtures`) through the translation and the readers the
//! connection uses, in `connection.rs`'s order, so every version is checked
//! against bytes vanilla produced rather than hand-built frames.

use std::collections::BTreeSet;
use std::io::Read;

use azalea_core::registry_holder::RegistryHolder;
use azalea_protocol::packets::ProtocolPacket;
use azalea_protocol::packets::config::ClientboundConfigPacket;
use azalea_protocol::packets::game::ClientboundGamePacket;
use azalea_protocol::packets::login::ClientboundLoginPacket;
use azalea_protocol::read::deserialize_packet;
use pomme_protocol::chunk::ChunkPacket;
use pomme_protocol::section::Section;
use pomme_protocol::version::{ProtocolVersion, tested_versions};
use pomme_protocol::{Direction, PacketTable, Phase};
use simdnbt::owned::NbtTag;

use super::chat::{ChatPacketError, InboundChat};
use super::chunk_batch::ChunkBatchSizeCalculator;
use super::commands::{CommandTree, FixedWords, SentWords, Words};
use super::sender::PacketSender;
use super::translate::Translation;
use crate::world::block::BlockStateTable;

/// Packets a version's join drops or misreads: the translation's deliberate
/// drops, and open bugs marked `TODO:`. A gap must still fail on every version
/// it names, so a fix forces its entry out.
const KNOWN_GAPS: &[Gap] = &[
    gap("1.20.1", "1.21.1", "recipe", "no native equivalent"),
    gap(
        "1.20.1",
        "1.21.1",
        "update_recipes",
        "no mechanical mapping",
    ),
    gap("1.20.1", "1.20.4", "update_advancements", "old-form icons"),
    gap("1.20.1", "1.20.2", "server_data", "never read"),
    gap("1.20.1", "1.20.1", "update_enabled_features", "never read"),
    gap("26.3", "26.3", "post_effects", "no native equivalent"),
];

struct Gap {
    /// Oldest and newest version it covers.
    versions: (&'static str, &'static str),
    /// The packet's name on the wire version.
    packet: &'static str,
    why: &'static str,
}

const fn gap(
    oldest: &'static str,
    newest: &'static str,
    packet: &'static str,
    why: &'static str,
) -> Gap {
    Gap {
        versions: (oldest, newest),
        packet,
        why,
    }
}

impl Gap {
    fn covers(&self, version: &ProtocolVersion, packet: &str) -> bool {
        let protocol = |name| ProtocolVersion::from_name(name).unwrap().protocol;
        let (oldest, newest) = (protocol(self.versions.0), protocol(self.versions.1));
        self.packet == packet && (oldest..=newest).contains(&version.protocol)
    }
}

#[test]
fn every_version_reads_its_join_traffic() {
    let mut unexpected = Vec::new();
    let mut gaps_hit = BTreeSet::new();
    for version in tested_versions() {
        for (packet, error) in replay(&version) {
            match KNOWN_GAPS.iter().position(|g| g.covers(&version, &packet)) {
                Some(gap) => {
                    gaps_hit.insert((gap, version.name));
                }
                None => unexpected.push(format!("{} {packet}: {error}", version.name)),
            }
        }
    }
    for (i, gap) in KNOWN_GAPS.iter().enumerate() {
        for version in tested_versions() {
            if gap.covers(&version, gap.packet) && !gaps_hit.contains(&(i, version.name)) {
                unexpected.push(format!(
                    "{} {} ({}): reads now; drop it from KNOWN_GAPS",
                    version.name, gap.packet, gap.why
                ));
            }
        }
    }
    assert!(unexpected.is_empty(), "\n{}", unexpected.join("\n"));
}

/// The registries a server leaves out for a client that has its packs are the
/// ones it sends one that hasn't: every recorded element, against the embedded
/// table filled in for it. The table may say more: the server keeps the fields
/// only it reads, such as `spawn_conditions`, to itself.
#[test]
fn known_packs_hold_what_the_server_would_send() {
    let mut wrong = Vec::new();
    for version in tested_versions() {
        if pomme_protocol::KnownPackTable::for_protocol(version.protocol).is_none() {
            continue;
        }
        let translation = Translation::for_protocol(version.protocol);
        let mut elements = 0;
        let bytes = fixture(&version).expect("a fixture");
        let records = pomme_protocol::capture::records(&bytes).expect("fixture records");
        let frames = records
            .into_iter()
            .filter(|(phase, _)| *phase == Phase::Configuration)
            .flat_map(|(_, frame)| match &translation {
                Some(t) => t.translate_config_frame(frame.into()),
                None => vec![frame.into()],
            });
        for frame in frames {
            let Ok(ClientboundConfigPacket::RegistryData(p)) = decode(&frame) else {
                continue;
            };
            let bare = p.entries.iter().map(|(id, _)| (id.clone(), None)).collect();
            let filled = match super::known_packs::fill_known_entries(
                version.protocol,
                &p.registry_id,
                bare,
            ) {
                Ok(filled) => filled,
                Err(e) => {
                    wrong.push(format!("{}: {e}", version.name));
                    continue;
                }
            };
            for ((id, sent), (_, ours)) in p.entries.iter().zip(&filled) {
                // Recorded with the packs claimed: the ids are all there is.
                let (Some(sent), Some(ours)) = (sent, ours) else {
                    continue;
                };
                elements += 1;
                let mut differ = Vec::new();
                differences(
                    &NbtTag::Compound(sent.clone()),
                    &NbtTag::Compound(ours.clone()),
                    "",
                    &mut differ,
                );
                if !differ.is_empty() {
                    let differ = differ.join(", ");
                    wrong.push(format!("{} {} {id}: {differ}", version.name, p.registry_id));
                }
            }
        }
        assert!(
            elements > 300 || translation.is_none(),
            "{}: {elements} elements",
            version.name
        );
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// Where `ours` says something else than `sent`. Numbers compare by value, a
/// list element by itself and an int array as a list, as a codec reads them
/// whatever tag they came in.
fn differences(sent: &NbtTag, ours: &NbtTag, at: &str, out: &mut Vec<String>) {
    let number = |tag: &NbtTag| match *tag {
        NbtTag::Byte(v) => Some(f64::from(v)),
        NbtTag::Short(v) => Some(f64::from(v)),
        NbtTag::Int(v) => Some(f64::from(v)),
        NbtTag::Long(v) => Some(v as f64),
        NbtTag::Float(v) => Some(f64::from(v)),
        NbtTag::Double(v) => Some(v),
        _ => None,
    };
    match (sent, ours) {
        (NbtTag::Compound(a), NbtTag::Compound(b)) => {
            let keys: BTreeSet<_> = a.keys().chain(b.keys()).map(|k| k.to_string()).collect();
            for key in keys {
                let at = format!("{at}/{key}");
                match (a.get(&key), b.get(&key)) {
                    (Some(a), Some(b)) => differences(a, b, &at, out),
                    (Some(a), None) => out.push(format!("{at} missing, sent {a:?}")),
                    (None, _) => {}
                }
            }
        }
        (NbtTag::List(a), NbtTag::List(b)) => {
            let (a, b) = (a.as_nbt_tags(), b.as_nbt_tags());
            if a.len() != b.len() {
                out.push(format!("{at} has {} of {}", b.len(), a.len()));
            }
            for (i, (a, b)) in a.iter().zip(&b).enumerate() {
                differences(a, b, &format!("{at}/{i}"), out);
            }
        }
        (NbtTag::IntArray(a), NbtTag::List(b)) if b.ints().as_ref() == Some(a) => {}
        _ => match (number(sent), number(ours)) {
            (Some(a), Some(b)) if (a - b).abs() <= 1e-6 * a.abs().max(1.0) => {}
            _ if sent == ours => {}
            _ => out.push(format!("{at} is {ours:?}, sent {sent:?}")),
        },
    }
}

/// Replays a live server's `--capture-frames` recording (`POMME_REPLAY`, at
/// wire protocol `POMME_REPLAY_PROTOCOL`, 774 by default) and writes every
/// frame the client drops or misreads to `POMME_REPLAY_OUT`, one per line:
/// the packet, the error, and the frame in hex as the server sent it and as
/// translated. For finding what a real server sends that the fixtures miss:
/// `cargo test -p pomme-client --lib replay_live_capture -- --ignored`.
#[test]
#[ignore = "needs a capture from a live server"]
fn replay_live_capture() {
    use std::fmt::Write as _;
    let path = std::env::var("POMME_REPLAY").expect("POMME_REPLAY names a capture");
    let out = std::env::var("POMME_REPLAY_OUT").expect("POMME_REPLAY_OUT names the report");
    let protocol = std::env::var("POMME_REPLAY_PROTOCOL").map_or(774, |p| p.parse().unwrap());
    // The raw readers consult the session protocol, as on a live connection.
    crate::version::set_session_protocol(protocol);
    let bytes = std::fs::read(path).expect("capture reads");
    let records = pomme_protocol::capture::records(&bytes).expect("capture records");

    let wire = PacketTable::for_protocol(protocol).expect("wire table");
    let translation = Translation::for_protocol(protocol);
    let mut session = Session::new(protocol);
    let hex = |bytes: &[u8]| {
        bytes.iter().fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
    };
    let (mut report, mut failed, mut total) = (String::new(), 0, 0);
    for (phase, frame) in records {
        total += 1;
        let id = pomme_protocol::codec::Reader::new(frame).varint().unwrap();
        let packet = wire
            .name_of(phase, Direction::Clientbound, id)
            .unwrap_or("?");
        let read = match phase {
            Phase::Login => session.login(translation.as_ref(), frame),
            Phase::Configuration => session.config(translation.as_ref(), frame),
            _ => session.game(translation.as_ref(), frame),
        };
        if let Err(error) = read {
            failed += 1;
            let translated = (phase == Phase::Game)
                .then(|| translation.as_ref()?.translate_game_frame(frame.into()))
                .flatten()
                .map_or_else(String::new, |t| hex(&t));
            let _ = writeln!(report, "{packet}	{error}	{}	{translated}", hex(frame));
        }
    }
    std::fs::write(out, report).expect("report writes");
    println!("{failed} of {total} frames failed");
}

/// Every frame of `version`'s fixture that the client would drop or misread,
/// as `(wire packet name, why)`.
fn replay(version: &ProtocolVersion) -> Vec<(String, String)> {
    let Some(bytes) = fixture(version) else {
        let fix = format!("no fixture; run `just wire-fixtures {}`", version.name);
        return vec![("-".into(), fix)];
    };
    let records = pomme_protocol::capture::records(&bytes).expect("fixture records");

    let protocol = version.protocol;
    // The raw readers consult the session protocol, as on a live connection.
    crate::version::set_session_protocol(protocol);
    let wire = PacketTable::for_protocol(protocol).expect("wire table");
    let translation = Translation::for_protocol(protocol);
    let mut session = Session::new(protocol);
    let mut failures = Vec::new();
    for (phase, frame) in records {
        let id = pomme_protocol::codec::Reader::new(frame).varint().unwrap();
        let packet = wire
            .name_of(phase, Direction::Clientbound, id)
            .unwrap_or("?")
            .to_owned();
        let read = match phase {
            Phase::Login => session.login(translation.as_ref(), frame),
            Phase::Configuration => session.config(translation.as_ref(), frame),
            _ => session.game(translation.as_ref(), frame),
        };
        if let Err(error) = read {
            failures.push((packet, error));
        }
    }
    crate::version::clear_session_protocol();
    let pre_1_20_5 = protocol <= ProtocolVersion::from_name("1.20.4").unwrap().protocol;
    if pre_1_20_5 && session.secure_chat.is_none() {
        failures.push(("server_data's secure-chat flag".into(), "not read".into()));
    }
    failures
}

/// azalea's typed decode, as the connection falls back to.
/// The recorded join of `version`, inflated.
fn fixture(version: &ProtocolVersion) -> Option<Vec<u8>> {
    let path = format!(
        "{}/src/net/wire-fixtures/{}/world/join.bin",
        env!("CARGO_MANIFEST_DIR"),
        version.name
    );
    let deflated = std::fs::read(path).ok()?;
    let mut bytes = Vec::new();
    flate2::read::DeflateDecoder::new(&deflated[..])
        .read_to_end(&mut bytes)
        .expect("fixture inflates");
    Some(bytes)
}

fn decode<P: ProtocolPacket + std::fmt::Debug>(frame: &[u8]) -> Result<P, String> {
    deserialize_packet(&mut std::io::Cursor::new(frame)).map_err(|e| e.to_string())
}

/// The connection state the readers consult, built up as the frames arrive.
pub(super) struct Session {
    protocol: i32,
    pub(super) registries: RegistryHolder,
    pub(super) words: SentWords,
    known_packs: bool,
    inbound_chat: InboundChat,
    config_less_login: bool,
    sender: PacketSender,
    batches: ChunkBatchSizeCalculator,
    events: crossbeam_channel::Sender<super::NetworkEvent>,
    pub(super) events_rx: crossbeam_channel::Receiver<super::NetworkEvent>,
    /// The login dimension's section count, which every chunk must carry.
    sections: Option<u32>,
    /// The secure-chat flag a pre-1.20.5 `server_data` carried.
    secure_chat: Option<bool>,
    // Kept so the readers' sends succeed.
    _outbound: tokio::sync::mpsc::UnboundedReceiver<super::sender::Outbound>,
}

impl Session {
    pub(super) fn new(protocol: i32) -> Self {
        let (out_tx, outbound) = tokio::sync::mpsc::unbounded_channel();
        let (events, events_rx) = crossbeam_channel::unbounded();
        Self {
            protocol,
            registries: RegistryHolder::default(),
            words: SentWords::default(),
            known_packs: false,
            inbound_chat: InboundChat::for_protocol(protocol),
            config_less_login: true,
            sender: PacketSender::new(out_tx),
            batches: ChunkBatchSizeCalculator::default(),
            events,
            events_rx,
            sections: None,
            secure_chat: None,
            _outbound: outbound,
        }
    }

    fn login(&mut self, translation: Option<&Translation>, frame: &[u8]) -> Result<(), String> {
        let frame = match translation {
            Some(t) => t.translate_login_frame(frame.into()),
            None => frame.into(),
        };
        decode::<ClientboundLoginPacket>(&frame).map(drop)
    }

    pub(super) fn config(
        &mut self,
        translation: Option<&Translation>,
        frame: &[u8],
    ) -> Result<(), String> {
        let frames = match translation {
            Some(t) => t.translate_config_frame(frame.into()),
            None => vec![frame.into()],
        };
        for frame in frames {
            if !super::dialog::handle_raw_dialog_packet(Phase::Configuration, &frame, &self.events)
            {
                self.configure(&frame)?;
            }
        }
        Ok(())
    }

    /// The registry state `connection.rs`'s config loop keeps.
    fn configure(&mut self, frame: &[u8]) -> Result<(), String> {
        match super::registry_wire::read_config(frame).map_err(|e| e.to_string())? {
            ClientboundConfigPacket::RegistryData(p) => {
                let entries = if self.known_packs {
                    super::known_packs::fill_known_entries(
                        self.protocol,
                        &p.registry_id,
                        p.entries,
                    )?
                } else {
                    p.entries
                };
                let names = entries.iter().map(|(id, _)| id);
                self.words.add_entries(&p.registry_id, names);
                super::registry_wire::append(&mut self.registries, p.registry_id, entries);
            }
            ClientboundConfigPacket::UpdateTags(p) => self.words.add_tags(&p.tags),
            ClientboundConfigPacket::SelectKnownPacks(p) => {
                self.known_packs =
                    !super::known_packs::select_packs(self.protocol, &p.known_packs).is_empty();
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn game(
        &mut self,
        translation: Option<&Translation>,
        frame: &[u8],
    ) -> Result<(), String> {
        // 1.20.1 carries the registries in its first game frame, `login`.
        if let Some(t) = translation.filter(|t| t.no_config_phase())
            && std::mem::take(&mut self.config_less_login)
        {
            let frames = t
                .split_login_registries(frame)
                .ok_or("no registries in the login frame")?;
            for frame in frames {
                self.configure(&frame)?;
            }
        }
        if let Some(flag) = translation.and_then(|t| t.server_data_secure_chat(frame)) {
            self.secure_chat = Some(flag);
        }
        let raw = match translation {
            Some(t) => t
                .translate_game_frame(frame.into())
                .ok_or("dropped by the translation")?,
            None => frame.into(),
        };

        let chat_types = super::connection::chat_types_from_registry_holder(&self.registries);
        match super::chat::handle_raw_chat_packet(
            &raw,
            &self.events,
            &chat_types,
            &mut self.inbound_chat,
        ) {
            Some(Err(ChatPacketError::Malformed(e))) => return Err(e.to_string()),
            Some(Err(ChatPacketError::Disconnect(key))) => return Err(key.to_string()),
            Some(Ok(())) => return Ok(()),
            None => {}
        }
        if let Some(login) = super::lifecycle_wire::read_login(&raw) {
            self.inbound_chat.reset();
            let login = login.map_err(|e| e.to_string())?;
            super::lifecycle_wire::login_events(&login, &self.registries, &self.events);
            self.sections = self.events_rx.try_iter().find_map(|event| match event {
                super::NetworkEvent::DimensionInfo(dimension) => Some(dimension.height / 16),
                _ => None,
            });
            return Ok(());
        }
        // Which names there are only matters to what is typed.
        let words = Words::new(self.protocol, FixedWords::default());
        if let Some(tree) = CommandTree::read(&raw, &words.into()) {
            return tree.map(drop).map_err(|e| e.to_string());
        }
        if super::dialog::handle_raw_dialog_packet(Phase::Game, &raw, &self.events) {
            return Ok(());
        }
        let blocks = BlockStateTable::for_protocol(self.protocol);
        if let Some((_, read)) = super::handler::decode_raw_game_packet(
            &raw,
            blocks,
            &self.registries,
            &self.sender,
            &mut self.batches,
            &self.events,
        ) {
            read?;
            return self.chunk_sections(&raw, blocks);
        }
        decode::<ClientboundGamePacket>(&raw).map(drop)
    }

    /// A chunk's sections as `Chunk::read` parses them once the world loads
    /// the column: exactly the login dimension's count, using up the buffer.
    /// A translation that misframes the sections still reads, just as garbage
    /// and more or fewer of them.
    fn chunk_sections(&self, raw: &[u8], blocks: BlockStateTable) -> Result<(), String> {
        let mut r = pomme_protocol::codec::Reader::new(raw);
        let id = r.varint().map_err(|e| e.to_string())?;
        let name = PacketTable::native()
            .name_of(Phase::Game, Direction::Clientbound, id)
            .unwrap_or_default();
        let Some(Ok(ChunkPacket::Level { sections, .. })) =
            pomme_protocol::chunk::read(name, &mut r)
        else {
            return Ok(());
        };
        let biomes = super::connection::biome_count(&self.registries);
        let expected = self
            .sections
            .ok_or("a chunk before the login's dimension")?;
        let mut r = pomme_protocol::codec::Reader::new(&sections);
        let mut count = 0;
        while r.remaining() > 0 {
            Section::read(&mut r, blocks.state_count(), biomes).map_err(|e| e.to_string())?;
            count += 1;
        }
        if count != expected {
            return Err(format!("{count} sections, the dimension has {expected}"));
        }
        Ok(())
    }
}
