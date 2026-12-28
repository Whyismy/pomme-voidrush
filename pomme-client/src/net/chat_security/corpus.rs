//! What the real client of each version sends when it chats with a key, held
//! against ours: byte for byte, the signatures included.
//!
//! A recording starts with the player's `key`; `login` is a new connection, and
//! each line after it what happens there, followed by a `sent FRAME` for every
//! packet that came of it. `ChatOracle.java` in `tools/vanilla-oracle` lists
//! the lines.
//!
//! `POMME_CHATS=<file>`, made by a client of `POMME_PROTOCOL`, is a whole
//! recording to play in place of the samples.

use std::io::Read;

use super::*;
use crate::net::translate::Translation;

const SAMPLES: [(i32, &[u8]); 4] = [
    (774, include_bytes!("../signed-chat/1.21.11.txt.gz")),
    (775, include_bytes!("../signed-chat/26.1.txt.gz")),
    (776, include_bytes!("../signed-chat/26.2.txt.gz")),
    (777, include_bytes!("../signed-chat/26.3.txt.gz")),
];

#[test]
fn every_chat_is_signed_as_vanilla_signs_it() {
    if let Ok(path) = std::env::var("POMME_CHATS") {
        let protocol = std::env::var("POMME_PROTOCOL").expect("POMME_PROTOCOL");
        let recording = std::fs::read_to_string(path).expect("the recording reads");
        play(protocol.parse().expect("a protocol"), &recording);
        return;
    }
    for (protocol, sample) in SAMPLES {
        let mut recording = String::new();
        flate2::read::GzDecoder::new(sample)
            .read_to_string(&mut recording)
            .expect("the sample unpacks");
        play(protocol, &recording);
    }
}

fn play(protocol: i32, recording: &str) {
    crate::version::set_session_protocol(protocol);
    let translation = Translation::for_protocol(protocol);
    let mut lines = recording.lines().peekable();
    let (player, key_pair) = read_key(lines.next().expect("a key"));
    let (key_pair_tx, _key_pairs) = mpsc::unbounded_channel();
    let mut sender = ChatSender::new(player, player, None, key_pair_tx);
    let (mut sent, mut signed) = (0, 0);
    while let Some(line) = lines.next() {
        let frame = act(&mut sender, &key_pair, line);
        let ours: Vec<String> = frame
            .map(|frame| match &translation {
                Some(t) if t.translates_outbound() => t.translate_outbound_game_frame(frame),
                _ => vec![frame],
            })
            .unwrap_or_default()
            .iter()
            .map(|frame| frame.iter().map(|byte| format!("{byte:02x}")).collect())
            .collect();
        let mut theirs = Vec::new();
        while let Some(frame) = lines.peek().and_then(|line| line.strip_prefix("sent ")) {
            theirs.push(frame.to_owned());
            lines.next();
        }
        assert_eq!(ours, theirs, "protocol {protocol}, packet {sent}: {line}");
        sent += theirs.len();
        if sender.session.is_some() && line.starts_with('c') {
            signed += theirs.len();
        }
    }
    println!("protocol {protocol}: {sent} packets the same, {signed} of them chats with a key");
    assert!(signed > 0);
}

fn read_key(line: &str) -> (Uuid, Arc<ProfileKeyPair>) {
    let parts: Vec<&str> = line.split(' ').collect();
    let ["key", player, expires, private, public, signature] = parts[..] else {
        panic!("no key: {line}");
    };
    let expires_at_ms = expires.parse().expect("a time");
    let key_pair = ProfileKeyPair {
        private_key: RsaPrivateKey::from_pkcs8_der(&unhex(private)).expect("a private key"),
        public_key_der: unhex(public),
        key_signature: unhex(signature),
        expires_at_ms,
        refreshed_after_ms: expires_at_ms,
    };
    (player.parse().expect("a player"), Arc::new(key_pair))
}

/// Does what a line says and gives what is sent for it.
fn act(sender: &mut ChatSender, key_pair: &Arc<ProfileKeyPair>, line: &str) -> Option<Vec<u8>> {
    let (what, rest) = line.split_once(' ').unwrap_or((line, ""));
    match what {
        "login" => {
            sender.login(false);
            None
        }
        "session" => Some(sender.start_session(key_pair.clone(), rest.parse().expect("an id"))),
        "seen" => {
            let (number, shown) = rest.split_once(' ').expect("a number and whether");
            sender.mark(ChatMark::Processed {
                signature: numbered(number),
                shown: shown.parse().expect("whether it is shown"),
            })
        }
        "deleted" => sender.mark(ChatMark::Deleted {
            signature: numbered(rest),
        }),
        "ack" => sender.flush_ack(),
        "chat" | "command" => {
            let mut parts = rest.splitn(3, ' ');
            let mut next = || parts.next().expect("a time, a salt and a text");
            let (millis, salt) = (next().parse().unwrap(), next().parse().unwrap());
            let mut values =
                serde_json::Deserializer::from_str(next()).into_iter::<serde_json::Value>();
            let text = values.next().expect("a text").expect("a string");
            let signed = values.next().map_or_else(Vec::new, |value| {
                serde_json::from_value(value.expect("a list")).expect("names and texts")
            });
            let input = ChatInput {
                text: text.as_str().expect("a string").to_owned(),
                signed,
            };
            Some(sender.encode_input_at(&input, millis, salt).unwrap())
        }
        _ => panic!("what is {line}?"),
    }
}

fn numbered(number: &str) -> [u8; 256] {
    let number: i32 = number.parse().expect("a number");
    number.to_be_bytes().repeat(64).try_into().unwrap()
}

fn unhex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex"))
        .collect()
}
