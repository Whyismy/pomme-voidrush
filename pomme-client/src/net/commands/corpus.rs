//! What the real client of each version makes of commands that are typed, held
//! against ours: how far it reads them, what of them it signs, what it asks
//! the server and what it offers.
//!
//! A recording starts with what its server sent and what the client has:
//! `configuration NAME FRAME`, `play commands FRAME` and `sounds [ID…]`. Then
//! `knows {…}` is who and what is around, until the next, and `type CARET
//! "TEXT"` a command, followed by what came of it: `read END VALID
//! [[NAME, TEXT]…]`, `ask "TEXT"` for each request it sent, and `offer START
//! ["TEXT"…]`. All positions count UTF-16 units, the `/` included.
//!
//! `POMME_COMMANDS=<file>`, made by a client of `POMME_PROTOCOL`, is a whole
//! recording (`tools/vanilla-oracle`) to play in place of the samples.

use std::io::Read;
use std::sync::Arc;

use serde_json::Value;

use super::{CommandTree, Commands, FixedWords, Known, Words};
use crate::net::translate::Translation;
use crate::net::wire_corpus::Session;

const SAMPLES: [(i32, &[u8]); 3] = [
    (774, include_bytes!("../typed-commands/1.21.11.txt.gz")),
    (776, include_bytes!("../typed-commands/26.2.txt.gz")),
    (777, include_bytes!("../typed-commands/26.3.txt.gz")),
];

#[test]
fn every_command_reads_as_vanillas_does() {
    if let Ok(path) = std::env::var("POMME_COMMANDS") {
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

/// What came of a command that was typed.
#[derive(Debug, Default, PartialEq)]
struct Outcome {
    /// How far it could be read.
    end: usize,
    is_valid: bool,
    signed: Vec<(String, String)>,
    asked: Vec<String>,
    /// Where they go, and what is offered.
    offered: Option<(usize, Vec<String>)>,
}

fn play(protocol: i32, recording: &str) {
    crate::version::set_session_protocol(protocol);
    let recording = recording.replace('\r', "");
    let mut blocks = recording.split("\nknows ");
    let (tree, sounds) = read_head(protocol, blocks.next().expect("a head"));
    let mut commands = Commands {
        tree,
        known: Known::default(),
    };
    let (mut typed, mut wrong) = (0, Vec::new());
    for block in blocks {
        let mut lines = block.lines().peekable();
        let known = lines.next().expect("what is known");
        commands.known = read_known(known, &sounds);
        while let Some(line) = lines.next() {
            let command = line.strip_prefix("type ").expect("a command");
            let (caret, text) = command.split_once(' ').expect("a caret and a text");
            let (caret, text) = (number(caret), string(&json(text)));
            let mut theirs = Outcome::default();
            while let Some(line) = lines.next_if(|line| !line.starts_with("type ")) {
                theirs.read_line(line);
            }
            let ours = type_in(&commands, &text, caret);
            typed += 1;
            if ours != theirs {
                let operator = commands.known.selectors;
                wrong.push(format!(
                    "{text:?} at {caret}, operator {operator}\n  ours {ours:?}\n  vanilla {theirs:?}"
                ));
            }
        }
    }
    crate::version::clear_session_protocol();
    let shown = wrong[..wrong.len().min(8)].join("\n");
    assert!(
        wrong.is_empty(),
        "{protocol}: {} of {typed} commands differ\n{shown}",
        wrong.len()
    );
    assert!(typed > 1500, "{protocol}: only {typed} commands");
    println!("{protocol}: {typed} commands");
}

/// The commands of the server, and the sounds of the client.
fn read_head(protocol: i32, head: &str) -> (CommandTree, Arc<[String]>) {
    let translation = Translation::for_protocol(protocol);
    let translation = translation.as_ref();
    let mut session = Session::new(protocol);
    let (mut tree, mut sounds) = (None, Vec::new());
    for line in head.lines() {
        let (phase, rest) = line.split_once(' ').expect("two words");
        match phase {
            "configuration" => {
                let (name, frame) = rest.split_once(' ').expect("a name and a frame");
                session.config(translation, &bytes(frame)).expect(name);
            }
            "play" => {
                let frame = rest.strip_prefix("commands ").expect("the commands");
                let frame = bytes(frame);
                let native = match translation {
                    Some(translation) => translation.translate_game_frame(frame.as_slice().into()),
                    None => Some(frame.as_slice().into()),
                };
                let old = Words::new(protocol, FixedWords::of(protocol));
                let words = std::mem::take(&mut session.words).after(&old);
                let read = CommandTree::read(&native.expect("a native frame"), &Arc::new(words));
                tree = Some(read.expect("the commands").expect("commands that read"));
            }
            "sounds" => sounds = strings(&json(rest)),
            _ => {}
        }
    }
    (tree.expect("the commands"), sounds.into())
}

fn read_known(line: &str, sounds: &Arc<[String]>) -> Known {
    let known = json(line);
    let axes = |name: &str| -> Option<[f64; 3]> {
        let axes = known[name].as_array()?.iter();
        let axes: Vec<f64> = axes.map(|axis| axis.as_f64().expect("a number")).collect();
        axes.try_into().ok()
    };
    Known {
        players: strings(&known["players"]),
        teams: strings(&known["teams"]),
        entity: known["entity"].as_str().map(str::to_owned),
        block: axes("block").map(|axes| axes.map(|axis| axis as i32)),
        point: axes("point"),
        levels: strings(&known["levels"]),
        sounds: sounds.clone(),
        selectors: known["operator"].as_bool().expect("a flag"),
    }
}

impl Outcome {
    fn read_line(&mut self, line: &str) {
        let (what, rest) = line.split_once(' ').expect("two words");
        match what {
            "read" => {
                let mut words = rest.splitn(3, ' ');
                let mut word = || words.next().expect("three words");
                self.end = number(word());
                self.is_valid = word() == "1";
                let signed = json(word());
                let signed = signed.as_array().expect("the signed ones").iter();
                self.signed = signed
                    .map(|one| (string(&one[0]), string(&one[1])))
                    .collect();
            }
            "ask" => self.asked.push(string(&json(rest))),
            "offer" => {
                let (start, texts) = rest.split_once(' ').expect("a place and the texts");
                self.offered = Some((number(start), strings(&json(texts))));
            }
            _ => panic!("{line}"),
        }
    }
}

fn type_in(commands: &Commands, text: &str, caret: usize) -> Outcome {
    let Commands { tree, known } = commands;
    let parse = tree.parse_command(text, known.selectors);
    let (end, is_valid) = parse.read();
    let units = |at: usize| text[..at].encode_utf16().count();
    let caret = text
        .char_indices()
        .map(|(at, _)| at)
        .chain([text.len()])
        .find(|&at| units(at) >= caret)
        .expect("a caret in the text");
    let completions = parse.completions(caret, known);
    let asked = vec![text[..caret].to_owned(); completions.asks];
    let offered = asked.is_empty().then(|| completions.known());
    Outcome {
        end: units(end),
        is_valid,
        signed: tree.signable_arguments(&text[1..], known.selectors),
        asked,
        offered: offered
            .filter(|offered| !offered.options.is_empty())
            .map(|offered| {
                let texts = offered.options.into_iter().map(|option| option.text);
                (units(offered.range.start), texts.collect())
            }),
    }
}

fn json(text: &str) -> Value {
    serde_json::from_str(text).expect("JSON")
}

fn string(value: &Value) -> String {
    value.as_str().expect("a text").to_owned()
}

fn strings(value: &Value) -> Vec<String> {
    let texts = value.as_array().expect("texts").iter();
    texts.map(string).collect()
}

fn number(text: &str) -> usize {
    text.parse().expect("a number")
}

fn bytes(hex: &str) -> Vec<u8> {
    let pairs = hex.as_bytes().chunks(2);
    pairs
        .map(|pair| {
            let pair = std::str::from_utf8(pair).expect("ASCII");
            u8::from_str_radix(pair, 16).expect("a byte")
        })
        .collect()
}
