//! Commands for the tests.

use std::sync::{Arc, OnceLock};

use pomme_protocol::codec::Reader as WireReader;

use super::arguments::Parser;
use super::tree::{CommandTree, Kind, Node, Source};
use super::words::{FixedWords, Words};
use super::{Commands, Known};

/// What 26.2 has names for, before a server has sent any.
pub(super) fn words() -> &'static Arc<Words> {
    static WORDS: OnceLock<Arc<Words>> = OnceLock::new();
    WORDS.get_or_init(|| Arc::new(Words::new(776, FixedWords::of(776))))
}

/// The type of argument `name`, with the properties a server sends for it.
pub(super) fn parser(name: &str, properties: &[u8]) -> Parser {
    let mut wire = WireReader::new(properties);
    let parser = Parser::decode(name, &mut wire).expect("properties of its own");
    wire.ensure_eof().expect("no more properties");
    parser.expect("a type of argument")
}

pub(super) fn entity() -> Parser {
    parser("entity", &[0])
}

pub(super) fn integer() -> Parser {
    parser("brigadier:integer", &[0])
}

fn node(kind: Kind, children: Vec<u32>, is_executable: bool) -> Node {
    Node {
        kind,
        children,
        redirect: None,
        is_executable,
        is_restricted: false,
    }
}

pub(super) fn root(children: Vec<u32>) -> Node {
    node(Kind::Root, children, false)
}

pub(super) fn literal(name: &str, children: Vec<u32>, is_executable: bool) -> Node {
    node(Kind::Literal(name.to_owned()), children, is_executable)
}

pub(super) fn argument(
    name: &str,
    parser: Parser,
    children: Vec<u32>,
    is_executable: bool,
) -> Node {
    let kind = Kind::Argument {
        name: name.to_owned(),
        parser,
        source: None,
    };
    node(kind, children, is_executable)
}

/// An argument that the server is asked about, whatever its type is.
pub(super) fn asked(name: &str, parser: Parser, children: Vec<u32>, is_executable: bool) -> Node {
    let kind = Kind::Argument {
        name: name.to_owned(),
        parser,
        source: Some(Source::Server),
    };
    node(kind, children, is_executable)
}

impl Node {
    pub(super) fn redirected(self, target: u32) -> Self {
        Self {
            redirect: Some(target),
            ..self
        }
    }

    pub(super) fn restricted(self) -> Self {
        Self {
            is_restricted: true,
            ..self
        }
    }
}

/// The commands below the first of `nodes`.
pub(super) fn tree(nodes: Vec<Node>) -> CommandTree {
    CommandTree::of(nodes, 0, words().clone())
}

/// `mode`, which goes on with `on` or one of `count` arguments that the server
/// is asked about.
pub fn asking(count: u32) -> Commands {
    let mut nodes = vec![
        root(vec![1]),
        literal("mode", (2..3 + count).collect(), false),
        literal("on", vec![], true),
    ];
    nodes.extend((0..count).map(|i| {
        let parser = parser("brigadier:bool", &[]);
        asked(&format!("mode{i}"), parser, vec![], true)
    }));
    Commands {
        tree: tree(nodes),
        known: Known::default(),
    }
}

/// `time set {day, night}`, `msg <targets> <message>`, `gamemode <gamemode>`,
/// which the server is asked about, and `gamerule`, for one of the players
/// Steve and alex_99.
pub fn commands() -> Commands {
    let tree = tree(vec![
        root(vec![1, 5, 8, 10]),
        literal("time", vec![2], false),
        literal("set", vec![3, 4], false),
        literal("day", vec![], true),
        literal("night", vec![], true),
        literal("msg", vec![6], false),
        argument("targets", parser("entity", &[2]), vec![7], false),
        argument("message", parser("message", &[]), vec![], true),
        literal("gamemode", vec![9], false),
        asked("gamemode", parser("brigadier:bool", &[]), vec![], true),
        literal("gamerule", vec![], true),
    ]);
    let known = Known {
        players: vec!["Steve".to_owned(), "alex_99".to_owned()],
        ..Known::default()
    };
    Commands { tree, known }
}
