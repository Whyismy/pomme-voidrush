//! The server's commands: reading what is typed by them, and what could be
//! typed next. A server hears of every argument the client asks about, and
//! whether a command is signed goes by how it reads, so both are done as
//! vanilla does them.

mod arguments;
mod block_state;
#[cfg(test)]
mod corpus;
mod grammar;
mod item;
mod reader;
mod selector;
mod snbt;
mod suggest;
#[cfg(test)]
pub mod testing;
mod tree;
mod words;

pub use reader::SyntaxError;
pub use suggest::{Known, Suggestions, suggest_names};
pub use tree::*;
pub use words::{FixedWords, SentWords, Words};

/// The server's commands, and what their arguments could name.
#[derive(Default)]
pub struct Commands {
    pub tree: CommandTree,
    pub known: Known,
}
