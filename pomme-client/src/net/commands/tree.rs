//! The server's command tree, and Brigadier's way of reading a command by it.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use pomme_protocol::codec::{DecodeResult, Reader as WireReader};
use pomme_protocol::registries::{ClientRegistry, RegistryTable};
use pomme_protocol::{Direction, PacketTable, Phase};

use super::arguments::Parser;
use super::reader::{Reader, SyntaxError};
use super::suggest::{Builder, Found, Known, Suggestions};
use super::words::Words;

/// Where an argument's suggestions come from, if not from its type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Source {
    Server,
    Sounds,
    Effects,
    Entities,
}

impl Source {
    /// Anything the client has no provider for is the server's.
    fn named(id: &str) -> Self {
        match id {
            "minecraft:available_sounds" => Self::Sounds,
            "minecraft:post_effects" => Self::Effects,
            "minecraft:summonable_entities" => Self::Entities,
            _ => Self::Server,
        }
    }
}

pub(super) enum Kind {
    Root,
    Literal(String),
    Argument {
        name: String,
        parser: Parser,
        source: Option<Source>,
    },
}

pub(super) struct Node {
    pub(super) kind: Kind,
    pub(super) children: Vec<u32>,
    pub(super) redirect: Option<u32>,
    pub(super) is_executable: bool,
    pub(super) is_restricted: bool,
}

/// What the one who gives a command may do.
#[derive(Clone, Copy)]
struct Rights {
    selectors: bool,
    restricted: bool,
}

/// The server's command tree as a flat node list, and the names its arguments
/// go by. Mirrors the `CommandDispatcher` the vanilla client builds from
/// `ClientboundCommandsPacket`. Without one, it has no commands.
#[derive(Clone)]
pub struct CommandTree {
    nodes: Arc<[Node]>,
    root: u32,
    words: Arc<Words>,
}

impl Default for CommandTree {
    fn default() -> Self {
        Self {
            nodes: Arc::new([]),
            root: 0,
            words: Arc::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnattendedCommandCheck {
    NoIssues,
    SignatureRequired,
    PermissionsRequired,
    ParseErrors,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandTokenKind {
    Argument(usize),
    Unparsed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandTokenRange {
    pub range: Range<usize>,
    pub kind: CommandTokenKind,
}

/// One line of `CommandSuggestions.commandUsage` from the parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UsageLine {
    Usage(String),
    Error(SyntaxError),
}

/// `CommandSuggestions.updateUsageInfo`'s lines and the start of the
/// suggestion context they're drawn at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandUsage {
    pub lines: Vec<UsageLine>,
    pub start: usize,
}

/// What a caret in a command gets.
#[derive(Clone, Debug, Default)]
pub struct Completions {
    /// How many arguments ask the server, each on its own. All but the last
    /// go unanswered, and nothing is shown then.
    pub asks: usize,
    input: String,
    /// What the client found by itself, by each of the others.
    found: Vec<Found>,
}

impl Completions {
    /// All of them, if the server has nothing to add.
    pub fn known(self) -> Suggestions {
        Found::merge(&self.input, self.found).into_suggestions()
    }

    /// All of them, with the server's `answer`.
    pub fn answered(mut self, answer: Suggestions) -> Suggestions {
        self.found.push(answer.into());
        self.known()
    }
}

/// Vanilla `CommandSuggestions.currentParse`: the chat input's command,
/// parsed once per edit.
pub struct CommandParse {
    /// The commands it was parsed by, which the server may replace meanwhile.
    tree: CommandTree,
    input: String,
    parse: TreeParse,
    tokens: Vec<CommandTokenRange>,
    is_message: bool,
}

impl CommandParse {
    /// What was parsed, with its `/` if it had one. All positions are in it.
    pub fn input(&self) -> &str {
        &self.input
    }

    /// `CommandSuggestions.formatText`'s ranges: the last context's
    /// arguments, then any unparsed rest.
    pub fn tokens(&self) -> &[CommandTokenRange] {
        &self.tokens
    }

    /// `CommandSuggestions.currentParseIsMessage`.
    pub fn is_message(&self) -> bool {
        self.is_message
    }

    /// How far it could be read, and whether all of it is a command.
    #[cfg(test)]
    pub(super) fn read(&self) -> (usize, bool) {
        (self.parse.cursor, self.parse.is_valid(&self.input))
    }

    /// `CommandDispatcher.getCompletionSuggestions` with the caret at
    /// `cursor`.
    pub fn completions(&self, cursor: usize, known: &Known) -> Completions {
        let tree = &self.tree;
        let context = self.parse.find_suggestion_context(cursor);
        let Some((parent, start)) =
            context.and_then(|(parent, start)| Some((tree.node(parent)?, start.min(cursor))))
        else {
            return Completions::default();
        };
        let typed = &self.input[..cursor];
        let typed_lower = typed[start..].to_lowercase();
        let mut asks = 0;
        let mut found = Vec::new();
        for node in parent.children.iter().filter_map(|&child| tree.node(child)) {
            let mut builder = Builder::new(typed, start);
            let is_found = match &node.kind {
                Kind::Root => true,
                Kind::Literal(name) => {
                    if name.to_lowercase().starts_with(&typed_lower) {
                        builder.offer(name);
                    }
                    true
                }
                Kind::Argument { parser, source, .. } => match source {
                    Some(source) => builder.from_source(*source, &tree.words, known),
                    None => builder.argument(parser, &tree.words, known),
                },
            };
            if is_found {
                found.push(builder.finish());
            } else {
                asks += 1;
            }
        }
        Completions {
            asks,
            input: self.input.clone(),
            found,
        }
    }

    /// The parse-derived half of `CommandSuggestions.updateUsageInfo`, with
    /// the caret at `cursor`: the parse errors when nothing completes the
    /// input, else the parent's argument usage, falling back to
    /// `Commands.getParseException` for unparsed trailing input.
    pub fn usage(&self, cursor: usize, no_completions: bool) -> CommandUsage {
        let (tree, parse, input) = (&self.tree, &self.parse, self.input.as_str());
        let mut lines = Vec::new();
        let mut trailing = false;
        if cursor == input.len() {
            if no_completions && !parse.errors.is_empty() {
                lines.extend(parse.errors.iter().cloned().map(UsageLine::Error));
            } else if parse.cursor < input.len() {
                trailing = true;
            }
        }
        let (parent, start) = parse
            .find_suggestion_context(cursor)
            .unwrap_or((tree.root, 0));
        if lines.is_empty() {
            let usage: Vec<String> = tree
                .node(parent)
                .map(|parent| {
                    let children = parent.children.iter().copied();
                    children
                        .filter(|&child| tree.is_argument(child))
                        .filter_map(|child| tree.smart_usage(child, parent.is_executable, false))
                        .collect()
                })
                .unwrap_or_default();
            if usage.is_empty() && trailing {
                lines.extend(parse.parse_exception(input).map(UsageLine::Error));
            }
            lines.extend(usage.into_iter().map(UsageLine::Usage));
        }
        CommandUsage { lines, start }
    }
}

#[derive(Clone)]
struct ParsedNode {
    node: u32,
    range: Range<usize>,
}

/// Brigadier's `CommandContextBuilder`: the nodes parsed from `root` up to
/// the next redirect.
#[derive(Clone)]
struct ParseContext {
    root: u32,
    range: Range<usize>,
    nodes: Vec<ParsedNode>,
    executable: bool,
}

impl ParseContext {
    fn new(root: u32, start: usize) -> Self {
        Self {
            root,
            range: start..start,
            nodes: Vec::new(),
            executable: false,
        }
    }
}

/// Brigadier's `ParseResults`, with the context chain flattened.
pub(super) struct TreeParse {
    contexts: Vec<ParseContext>,
    /// Where the reader stopped.
    cursor: usize,
    /// Why each child failed where the reader stopped, in child order.
    errors: Vec<SyntaxError>,
    /// Nodes below which a vanilla parse may have taken another branch, as it
    /// may not take what an argument was given.
    uncertain: Vec<u32>,
}

impl TreeParse {
    /// `ClientPacketListener.isValidCommand`.
    fn is_valid(&self, input: &str) -> bool {
        self.cursor == input.len()
            && self.errors.is_empty()
            && self.contexts.last().is_some_and(|c| c.executable)
    }

    /// `Commands.getParseException`.
    pub(super) fn parse_exception(&self, input: &str) -> Option<SyntaxError> {
        if self.cursor == input.len() {
            return None;
        }
        if let [error] = self.errors.as_slice() {
            return Some(error.clone());
        }
        let key = if self.contexts.first().is_some_and(|c| c.range.is_empty()) {
            "command.unknown.command"
        } else {
            "command.unknown.argument"
        };
        Some(SyntaxError::at(key, self.cursor))
    }

    /// `ArgumentVisitor.visitArguments` filtered to `MessageArgument`, the
    /// only `SignedArgument`: `(name, range)` per parsed message.
    fn message_arguments<'a>(
        &'a self,
        tree: &'a CommandTree,
        reject_root_redirects: bool,
    ) -> impl Iterator<Item = (&'a str, Range<usize>)> + 'a {
        let root = self.contexts.first().map(|c| c.root);
        self.contexts
            .iter()
            .enumerate()
            .take_while(move |(i, c)| *i == 0 || !reject_root_redirects || Some(c.root) != root)
            .flat_map(|(_, c)| &c.nodes)
            .filter_map(|parsed| match tree.node(parsed.node).map(|n| &n.kind) {
                Some(Kind::Argument {
                    name,
                    parser: Parser::Message,
                    ..
                }) => Some((name.as_str(), parsed.range.clone())),
                _ => None,
            })
    }

    /// `CommandContextBuilder.findSuggestionContext`: the node whose children
    /// complete the input at `cursor`, and where that completion starts.
    fn find_suggestion_context(&self, cursor: usize) -> Option<(u32, usize)> {
        let mut contexts = self.contexts.iter().peekable();
        while let Some(context) = contexts.next() {
            if context.range.end < cursor {
                if contexts.peek().is_some() {
                    continue;
                }
                return Some(
                    context
                        .nodes
                        .last()
                        .map_or((context.root, context.range.start), |last| {
                            (last.node, last.range.end + 1)
                        }),
                );
            }
            let mut prev = context.root;
            for parsed in &context.nodes {
                if parsed.range.start <= cursor && cursor <= parsed.range.end {
                    return Some((prev, parsed.range.start));
                }
                prev = parsed.node;
            }
            return Some((prev, context.range.start));
        }
        None
    }
}

impl CommandTree {
    /// The tree of a `commands` packet of `words`' version, its id left out.
    pub fn decode(payload: &[u8], words: Arc<Words>) -> DecodeResult<Self> {
        const MOST_NODES: usize = 1 << 20;
        const NAME: usize = 32767;
        let mut wire = WireReader::new(payload);
        let parsers = RegistryTable::for_protocol(words.protocol)
            .ok_or_else(|| wire.error("argument types"))?;
        let count = wire.len(MOST_NODES)?;
        let mut nodes = Vec::with_capacity(count);
        for _ in 0..count {
            let flags = wire.u8()?;
            let children = wire.list(MOST_NODES, WireReader::varint)?;
            let redirect = if flags & 8 != 0 {
                Some(wire.varint()?)
            } else {
                None
            };
            let kind = match flags & 3 {
                0 => Kind::Root,
                1 => Kind::Literal(wire.utf(NAME)?.to_owned()),
                2 => {
                    let name = wire.utf(NAME)?.to_owned();
                    let id = wire.varint()?;
                    let parser = parsers.name_of(ClientRegistry::CommandArgumentType, id);
                    let parser = match parser {
                        Some(name) => Parser::decode(name, &mut wire)?,
                        None => None,
                    };
                    let parser = parser.ok_or_else(|| wire.error("argument type"))?;
                    let source = if flags & 0x10 != 0 {
                        Some(Source::named(wire.identifier()?))
                    } else {
                        None
                    };
                    Kind::Argument {
                        name,
                        parser,
                        source,
                    }
                }
                _ => return Err(wire.error("command node")),
            };
            nodes.push(Node {
                kind,
                children,
                redirect,
                is_executable: flags & 4 != 0,
                is_restricted: flags & 0x20 != 0,
            });
        }
        let root = wire.varint()?;
        wire.ensure_eof()?;
        Ok(Self {
            nodes: nodes.into(),
            root,
            words,
        })
    }

    #[cfg(test)]
    pub(super) fn of(nodes: Vec<Node>, root: u32, words: Arc<Words>) -> Self {
        Self {
            nodes: nodes.into(),
            root,
            words,
        }
    }

    /// Reads a native game frame, if it is `commands`; its argument types
    /// are still those of `words`' version.
    pub fn read(raw: &[u8], words: &Arc<Words>) -> Option<DecodeResult<Self>> {
        let mut wire = WireReader::new(raw);
        let id = wire.varint().ok()?;
        let name = PacketTable::native().name_of(Phase::Game, Direction::Clientbound, id);
        (name == Some("commands")).then(|| Self::decode(&raw[wire.pos()..], words.clone()))
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// The same commands, with other names for their arguments.
    pub fn with_words(&self, words: Arc<Words>) -> Self {
        Self {
            words,
            ..self.clone()
        }
    }

    fn node(&self, index: u32) -> Option<&Node> {
        self.nodes.get(index as usize)
    }

    fn is_argument(&self, index: u32) -> bool {
        matches!(
            self.node(index).map(|c| &c.kind),
            Some(Kind::Argument { .. })
        )
    }

    fn subtree_has_message(&self, start: u32) -> bool {
        let mut stack = vec![start];
        let mut visited = HashSet::new();
        while let Some(index) = stack.pop() {
            if !visited.insert(index) {
                continue;
            }
            let Some(node) = self.node(index) else {
                continue;
            };
            let is_message = matches!(
                node.kind,
                Kind::Argument {
                    parser: Parser::Message,
                    ..
                }
            );
            if is_message {
                return true;
            }
            stack.extend(node.children.iter().copied());
            stack.extend(node.redirect);
        }
        false
    }

    /// The top-level commands the server offers this player. Logged as a
    /// diagnostic, since an op-only command like `time` is absent from the
    /// tree of an unprivileged player.
    pub fn root_child_names(&self) -> Vec<&str> {
        let root = self.node(self.root);
        root.into_iter()
            .flat_map(|root| &root.children)
            .filter_map(|&child| match &self.node(child)?.kind {
                Kind::Root => None,
                Kind::Literal(name) | Kind::Argument { name, .. } => Some(name.as_str()),
            })
            .collect()
    }

    /// `ClientPacketListener.verifyCommand` for a server-provided click
    /// command. A parse vanilla may see otherwise never reads as safe: it
    /// asks for a signature if a message could be involved, else reports
    /// parse errors.
    pub fn verify_unattended(&self, command: &str, selectors: bool) -> UnattendedCommandCheck {
        let parse = self.parse(command, 0, selectors);
        let signed = parse.message_arguments(self, true).next().is_some();
        if !parse.uncertain.is_empty() {
            return if signed
                || parse
                    .uncertain
                    .iter()
                    .any(|&node| self.subtree_has_message(node))
            {
                UnattendedCommandCheck::SignatureRequired
            } else if parse.contexts.iter().flat_map(|c| &c.nodes).any(|parsed| {
                self.node(parsed.node)
                    .is_some_and(|node| node.is_restricted)
            }) {
                UnattendedCommandCheck::PermissionsRequired
            } else {
                UnattendedCommandCheck::ParseErrors
            };
        }
        if !parse.is_valid(command) {
            return UnattendedCommandCheck::ParseErrors;
        }
        if signed {
            return UnattendedCommandCheck::SignatureRequired;
        }
        let nothing = Rights {
            selectors: false,
            restricted: false,
        };
        let restricted = self.parse_by(command, 0, nothing);
        if !restricted.is_valid(command) || !restricted.uncertain.is_empty() {
            return UnattendedCommandCheck::PermissionsRequired;
        }
        UnattendedCommandCheck::NoIssues
    }

    /// The raw values of the command's signable arguments, as vanilla
    /// `SignableCommand.of` collects them for a player who may use
    /// `selectors`, or may not.
    pub fn signable_arguments(&self, command: &str, selectors: bool) -> Vec<(String, String)> {
        self.parse(command, 0, selectors)
            .message_arguments(self, true)
            .map(|(name, range)| (name.to_owned(), command[range].to_owned()))
            .collect()
    }

    /// Brigadier's `CommandDispatcher.parse` from `start` on, by the player.
    pub(super) fn parse(&self, input: &str, start: usize, selectors: bool) -> TreeParse {
        let rights = Rights {
            selectors,
            restricted: true,
        };
        self.parse_by(input, start, rights)
    }

    fn parse_by(&self, input: &str, start: usize, rights: Rights) -> TreeParse {
        // Up to 1.20.6 a parse doesn't know whose it is.
        const ASKS_FOR_RIGHTS: i32 = 767;
        let rights = Rights {
            selectors: rights.selectors || self.words.protocol < ASKS_FOR_RIGHTS,
            ..rights
        };
        let context = ParseContext::new(self.root, start);
        self.parse_nodes(self.root, input, start, context, rights)
    }

    /// `CommandNode.getRelevantNodes`: the literal child named by the next
    /// word, else every argument child. A literal is only ever tried when it
    /// matches, so Brigadier's `literalIncorrect` can't arise.
    fn relevant_nodes(&self, node: &Node, input: &str, cursor: usize) -> Vec<u32> {
        let rest = &input[cursor..];
        let word = rest.split(' ').next().unwrap_or(rest);
        let literal = node.children.iter().copied().find(|&child| {
            matches!(
                self.node(child).map(|c| &c.kind),
                Some(Kind::Literal(name)) if name == word
            )
        });
        match literal {
            Some(literal) => vec![literal],
            None => node
                .children
                .iter()
                .copied()
                .filter(|&child| self.is_argument(child))
                .collect(),
        }
    }

    /// Brigadier's `CommandDispatcher.parseNodes`.
    fn parse_nodes(
        &self,
        node: u32,
        input: &str,
        cursor: usize,
        context: ParseContext,
        rights: Rights,
    ) -> TreeParse {
        let candidates: Vec<(u32, &Node)> = self
            .node(node)
            .map(|n| self.relevant_nodes(n, input, cursor))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|child| Some((child, self.node(child)?)))
            .filter(|(_, child)| rights.restricted || !child.is_restricted)
            .collect();
        let mut potentials = Vec::new();
        let mut errors = Vec::new();
        let mut uncertain = Vec::new();
        for &(child, child_node) in &candidates {
            let end = match &child_node.kind {
                Kind::Argument { parser, .. } => {
                    let mut reader = Reader::new(input, cursor);
                    match parser.read(&mut reader, &self.words, rights.selectors) {
                        Ok(is_sure) => {
                            if !is_sure {
                                uncertain.push(node);
                            }
                            reader.cursor
                        }
                        Err(error) => {
                            errors.push(error);
                            continue;
                        }
                    }
                }
                Kind::Literal(name) => cursor + name.len(),
                Kind::Root => continue,
            };
            if input.as_bytes().get(end).is_some_and(|&b| b != b' ') {
                errors.push(SyntaxError::at("command.expected.separator", end));
                continue;
            }
            let mut context = context.clone();
            context.nodes.push(ParsedNode {
                node: child,
                range: cursor..end,
            });
            context.range.end = context.range.end.max(end);
            context.executable = child_node.is_executable;
            let redirect = child_node.redirect;
            if end + if redirect.is_some() { 1 } else { 2 } > input.len() {
                potentials.push(TreeParse {
                    contexts: vec![context],
                    cursor: end,
                    errors: Vec::new(),
                    uncertain: Vec::new(),
                });
                continue;
            }
            let Some(target) = redirect else {
                potentials.push(self.parse_nodes(child, input, end + 1, context, rights));
                continue;
            };
            let child_context = ParseContext::new(target, end + 1);
            let mut parse = self.parse_nodes(target, input, end + 1, child_context, rights);
            parse.contexts.insert(0, context);
            parse.uncertain.extend(uncertain);
            return parse;
        }

        uncertain.extend(potentials.iter().flat_map(|p| p.uncertain.iter().copied()));
        // A sibling may have won had an uncertain branch parsed differently.
        if !uncertain.is_empty() && candidates.len() > 1 {
            uncertain.push(node);
        }
        potentials.sort_by_key(|p| (p.cursor < input.len(), !p.errors.is_empty()));
        let mut parse = potentials.into_iter().next().unwrap_or(TreeParse {
            contexts: vec![context],
            cursor,
            errors,
            uncertain: Vec::new(),
        });
        parse.uncertain = uncertain;
        parse
    }

    /// Parses the chat input as ChatScreen does, which leaves its `/` out.
    pub fn parse_command(&self, input: &str, selectors: bool) -> CommandParse {
        let start = usize::from(input.starts_with('/'));
        let parse = self.parse(input, start, selectors);
        let mut tokens: Vec<CommandTokenRange> = parse
            .contexts
            .last()
            .into_iter()
            .flat_map(|c| &c.nodes)
            .filter(|parsed| self.is_argument(parsed.node))
            .enumerate()
            .map(|(i, parsed)| CommandTokenRange {
                range: parsed.range.clone(),
                kind: CommandTokenKind::Argument(i),
            })
            .collect();
        if parse.cursor < input.len() {
            tokens.push(CommandTokenRange {
                range: parse.cursor..input.len(),
                kind: CommandTokenKind::Unparsed,
            });
        }
        let is_message = parse.message_arguments(self, false).next().is_some();
        CommandParse {
            tree: self.clone(),
            input: input.to_owned(),
            parse,
            tokens,
            is_message,
        }
    }

    /// Brigadier's private `CommandDispatcher.getSmartUsage`.
    fn smart_usage(&self, node_id: u32, optional: bool, deep: bool) -> Option<String> {
        let node = self.node(node_id)?;
        let usage = usage_text(node);
        let this = if optional {
            format!("[{usage}]")
        } else {
            usage
        };
        if deep {
            return Some(this);
        }
        if let Some(redirect) = node.redirect {
            let redirect = if redirect == self.root {
                "...".to_owned()
            } else {
                format!("-> {}", usage_text(self.node(redirect)?))
            };
            return Some(format!("{this} {redirect}"));
        }

        let child_optional = node.is_executable;
        match node.children.as_slice() {
            &[child] => {
                if let Some(usage) = self.smart_usage(child, child_optional, child_optional) {
                    return Some(format!("{this} {usage}"));
                }
            }
            children @ [_, _, ..] => {
                let mut child_usage: Vec<String> = Vec::new();
                for usage in children
                    .iter()
                    .filter_map(|&child| self.smart_usage(child, child_optional, true))
                {
                    if !child_usage.contains(&usage) {
                        child_usage.push(usage);
                    }
                }
                match child_usage.as_slice() {
                    [usage] => {
                        let usage = if child_optional {
                            format!("[{usage}]")
                        } else {
                            usage.clone()
                        };
                        return Some(format!("{this} {usage}"));
                    }
                    [_, _, ..] => {
                        let group = children
                            .iter()
                            .filter_map(|&child| self.node(child))
                            .map(usage_text)
                            .collect::<Vec<_>>()
                            .join("|");
                        let (open, close) = if child_optional {
                            ('[', ']')
                        } else {
                            ('(', ')')
                        };
                        return Some(format!("{this} {open}{group}{close}"));
                    }
                    [] => {}
                }
            }
            [] => {}
        }
        Some(this)
    }
}

/// `CommandNode.getUsageText`.
fn usage_text(node: &Node) -> String {
    match &node.kind {
        Kind::Root => String::new(),
        Kind::Literal(name) => name.clone(),
        Kind::Argument { name, .. } => format!("<{name}>"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use super::*;

    fn signed(t: &CommandTree, command: &str) -> Vec<(String, String)> {
        t.signable_arguments(command, true)
    }

    fn message(value: &str) -> Vec<(String, String)> {
        vec![("message".to_owned(), value.to_owned())]
    }

    fn check(t: &CommandTree, command: &str) -> UnattendedCommandCheck {
        t.verify_unattended(command, true)
    }

    fn message_parser() -> Parser {
        parser("message", &[])
    }

    fn vec3() -> Parser {
        parser("vec3", &[])
    }

    /// root -> msg <targets> <message>, say <message>,
    /// execute {as <targets> -> execute, run -> root}, tp <pos> <message>
    fn vanilla_like() -> Vec<Node> {
        vec![
            root(vec![1, 4, 5, 9]),
            literal("msg", vec![2], false),
            argument("targets", parser("entity", &[2]), vec![3], false),
            argument("message", message_parser(), vec![], true),
            literal("say", vec![3], false),
            literal("execute", vec![6, 8], false),
            literal("as", vec![7], false),
            argument("targets", entity(), vec![], false).redirected(5),
            literal("run", vec![], false).redirected(0),
            literal("tp", vec![10], false),
            argument("pos", vec3(), vec![3], true),
        ]
    }

    /// root -> time set day
    fn time_set_day_tree() -> CommandTree {
        tree(vec![
            root(vec![1]),
            literal("time", vec![2], false),
            literal("set", vec![3], false),
            literal("day", vec![], true),
        ])
    }

    #[test]
    fn literal_only_commands_are_unsigned() {
        let t = time_set_day_tree();
        assert_eq!(t.root_child_names(), ["time"]);
        assert!(signed(&t, "time set day").is_empty());
        assert!(signed(&t, "nonexistent foo").is_empty());
        assert_eq!(check(&t, "time set day"), UnattendedCommandCheck::NoIssues);
    }

    #[test]
    fn message_takes_the_rest_of_the_command() {
        let t = tree(vanilla_like());
        assert_eq!(
            signed(&t, "msg Steve hello  there"),
            message("hello  there")
        );
        assert_eq!(signed(&t, "say hi"), message("hi"));
        assert!(signed(&t, "msg Steve").is_empty());
        assert!(signed(&t, "msg Steve ").is_empty());
        assert_eq!(signed(&t, "tp ~ ~1 ~ back soon"), message("back soon"));
    }

    #[test]
    fn selectors_are_for_those_who_may_use_them() {
        let t = tree(vanilla_like());
        let command = "msg @a[name=\"a ] b\", tag=x] hi";
        assert_eq!(signed(&t, command), message("hi"));
        assert_eq!(t.signable_arguments(command, false), []);
        assert_eq!(signed(&t, "msg @a[tag=x hi"), []);
        assert_eq!(
            t.verify_unattended("execute as @a run tp ~ ~ ~", false),
            UnattendedCommandCheck::ParseErrors
        );
    }

    #[test]
    fn root_redirects_stop_collecting_but_other_redirects_continue() {
        let t = tree(vanilla_like());
        assert!(signed(&t, "execute run say hi").is_empty());
        assert!(signed(&t, "execute as @a run say hi").is_empty());
        let t = tree(vec![
            root(vec![1, 3]),
            literal("tell", vec![2], false),
            argument("message", message_parser(), vec![], true),
            literal("w", vec![4], false),
            literal("whisper", vec![], false).redirected(1),
        ]);
        assert_eq!(signed(&t, "w whisper hi"), message("hi"));
    }

    #[test]
    fn unattended_verifier_requires_signatures_for_messages() {
        let t = tree(vanilla_like());
        assert_eq!(
            check(&t, "msg Steve hello there"),
            UnattendedCommandCheck::SignatureRequired
        );
        // Not executable without the message, so the parse isn't valid.
        for command in ["msg Steve", "msg", "nonexistent foo"] {
            assert_eq!(
                check(&t, command),
                UnattendedCommandCheck::ParseErrors,
                "{command:?}"
            );
        }
    }

    #[test]
    fn unattended_verifier_fails_closed_for_unparsed_arguments() {
        let t = tree(vec![
            root(vec![1]),
            literal("number", vec![2], false),
            argument("value", integer(), vec![], true),
        ]);
        assert_eq!(
            check(&t, "number not-an-int"),
            UnattendedCommandCheck::ParseErrors
        );
    }

    #[test]
    fn unattended_verifier_prefers_signature_confirmation_for_ambiguous_message_branch() {
        let t = tree(vec![
            root(vec![1]),
            literal("mixed", vec![2, 3], false),
            argument("number", integer(), vec![], true),
            argument("message", message_parser(), vec![], true),
        ]);
        assert_eq!(
            check(&t, "mixed hello"),
            UnattendedCommandCheck::SignatureRequired
        );
    }

    #[test]
    fn unattended_verifier_fails_closed_through_redirects_and_trailing_input() {
        let t = tree(vec![
            root(vec![1, 4]),
            literal("alias", vec![], false).redirected(2),
            literal("target", vec![3], false),
            argument("message", message_parser(), vec![], true),
            literal("plain", vec![], true),
        ]);
        assert_eq!(
            check(&t, "alias hello"),
            UnattendedCommandCheck::SignatureRequired
        );
        assert_eq!(
            check(&t, "plain extra"),
            UnattendedCommandCheck::ParseErrors
        );
    }

    #[test]
    fn unattended_verifier_reports_restricted_nodes() {
        let t = tree(vec![
            root(vec![1, 2]),
            literal("admin", vec![], true).restricted(),
            literal("kill", vec![3], false).restricted(),
            argument("targets", entity(), vec![], true),
        ]);
        for command in ["admin", "kill @e[type=zombie]"] {
            assert_eq!(
                check(&t, command),
                UnattendedCommandCheck::PermissionsRequired,
                "{command:?}"
            );
        }
    }

    #[test]
    fn unattended_verifier_rejects_stray_whitespace() {
        let t = time_set_day_tree();
        for command in [
            " time set day",
            "time set day ",
            "time  set day",
            "time\tset day",
        ] {
            assert_eq!(
                check(&t, command),
                UnattendedCommandCheck::ParseErrors,
                "{command:?}"
            );
        }
    }

    #[test]
    fn unattended_verifier_checks_signatures_before_permissions() {
        let mut nodes = vanilla_like();
        nodes[4].is_restricted = true;
        nodes[5].is_restricted = true;
        let t = tree(nodes);
        assert_eq!(
            check(&t, "say hi"),
            UnattendedCommandCheck::SignatureRequired
        );
        for command in ["execute run say hi", "execute as @a run say hi"] {
            assert_eq!(
                check(&t, command),
                UnattendedCommandCheck::PermissionsRequired,
                "{command:?}"
            );
        }
    }

    /// root -> trigger <objective> [add|set <value>]
    fn trigger_tree() -> CommandTree {
        tree(vec![
            root(vec![1]),
            literal("trigger", vec![2], false),
            argument("objective", parser("objective", &[]), vec![3, 4], true),
            literal("add", vec![5], false),
            literal("set", vec![5], false),
            argument("value", integer(), vec![], true),
        ])
    }

    /// root -> tp {<location>, <destination>, <targets> {<location>,
    /// <destination>}}, execute {as <targets> -> execute, run -> root}
    fn teleport_tree() -> CommandTree {
        tree(vec![
            root(vec![1, 7]),
            literal("tp", vec![2, 3, 4], false),
            argument("location", vec3(), vec![], true),
            argument("destination", entity(), vec![], true),
            argument("targets", entity(), vec![5, 6], false),
            argument("location", vec3(), vec![], true),
            argument("destination", entity(), vec![], true),
            literal("execute", vec![8, 10], false),
            literal("as", vec![9], false),
            argument("targets", entity(), vec![], false).redirected(7),
            literal("run", vec![], false).redirected(0),
        ])
    }

    fn arguments(ranges: &[(usize, usize)]) -> Vec<CommandTokenRange> {
        ranges
            .iter()
            .enumerate()
            .map(|(i, &(start, end))| CommandTokenRange {
                range: start..end,
                kind: CommandTokenKind::Argument(i),
            })
            .collect()
    }

    fn parsed(t: &CommandTree, input: &str) -> CommandParse {
        t.parse_command(input, true)
    }

    /// How often `input` asks the server, and what the client itself offers,
    /// from where on.
    fn complete(t: &CommandTree, input: &str, caret: usize) -> (usize, usize, Vec<String>) {
        let completions = parsed(t, input).completions(caret, &Known::default());
        let asks = completions.asks;
        let known = completions.known();
        let texts = known.options.into_iter().map(|option| option.text);
        (asks, known.range.start, texts.collect())
    }

    fn usage(t: &CommandTree, input: &str, no_completions: bool) -> CommandUsage {
        parsed(t, input).usage(input.len(), no_completions)
    }

    #[test]
    fn trigger_usage_lists_each_child() {
        let t = trigger_tree();
        assert_eq!(
            check(&t, "trigger vote set 1"),
            UnattendedCommandCheck::NoIssues
        );
        assert_eq!(
            usage(&t, "/trigger ", false),
            CommandUsage {
                lines: vec![UsageLine::Usage("<objective> [add|set]".to_owned())],
                start: 9,
            }
        );
        assert_eq!(
            parsed(&t, "/trigger ").tokens(),
            [CommandTokenRange {
                range: 8..9,
                kind: CommandTokenKind::Unparsed,
            }]
        );
    }

    #[test]
    fn parse_takes_the_best_branch() {
        let t = teleport_tree();
        assert_eq!(
            parsed(&t, "/tp Steve 1 2 3").tokens(),
            arguments(&[(4, 9), (10, 15)])
        );
        // Two player names, as vanilla reads it: not a partial Vec3.
        assert_eq!(parsed(&t, "/tp 1 2").tokens(), arguments(&[(4, 5), (6, 7)]));
    }

    #[test]
    fn parse_colours_only_the_last_context() {
        let t = teleport_tree();
        assert_eq!(
            parsed(&t, "/execute as @a run tp ~ ~ ~").tokens(),
            arguments(&[(22, 27)])
        );
    }

    #[test]
    fn parse_marks_message_commands() {
        let t = tree(vanilla_like());
        assert!(parsed(&t, "/execute run say hi").is_message());
        assert!(!parsed(&t, "/tp ~ ~ ~").is_message());
    }

    #[test]
    fn usage_shows_parse_errors_only_without_completions() {
        let t = tree(vec![
            root(vec![1, 3]),
            literal("number", vec![2], false),
            argument("value", integer(), vec![], true),
            literal("time", vec![4], false),
            literal("set", vec![5], false),
            literal("day", vec![], true),
        ]);
        let error = |key, cursor| vec![UsageLine::Error(SyntaxError::at(key, cursor))];
        assert_eq!(
            usage(&t, "/number x", true).lines,
            error("parsing.int.expected", 8)
        );
        assert_eq!(
            usage(&t, "/number x", false).lines,
            vec![UsageLine::Usage("<value>".to_owned())]
        );
        // Trailing input with no usage falls back to getParseException.
        assert_eq!(
            usage(&t, "/time set x", false).lines,
            error("command.unknown.argument", 10)
        );
        assert_eq!(
            usage(&t, "/bogus", false).lines,
            error("command.unknown.command", 1)
        );
        // So does a command where the server has sent none.
        assert_eq!(
            usage(&CommandTree::default(), "/time", true).lines,
            error("command.unknown.command", 1)
        );
        // A lone exception is reported as itself.
        assert_eq!(
            t.parse("number 5x", 0, true).parse_exception("number 5x"),
            Some(SyntaxError::at("command.expected.separator", 8))
        );
        // Away from the end, errors wait and the caret's context gives the
        // usage: the root's, which has no arguments.
        let mid = parsed(&t, "/number x").usage(4, true);
        assert!(mid.lines.is_empty());
        assert_eq!(mid.start, 1);
    }

    #[test]
    fn completions_follow_the_parse() {
        // root -> execute {positioned <pos> -> execute, run -> root}
        let t = tree(vec![
            root(vec![1]),
            literal("execute", vec![2, 4], false),
            literal("positioned", vec![3], false),
            argument("pos", vec3(), vec![], false).redirected(1),
            literal("run", vec![], false).redirected(0),
        ]);
        let input = "/execute positioned ~ ~ ~ ";
        let options = vec!["positioned".to_owned(), "run".to_owned()];
        assert_eq!(complete(&t, input, input.len()), (0, input.len(), options));
    }

    #[test]
    fn completions_skip_quoted_strings_whole() {
        let t = tree(vec![
            root(vec![1]),
            literal("say2", vec![2], false),
            argument("text", parser("brigadier:string", &[1]), vec![3], false),
            literal("now", vec![], true),
        ]);
        let input = "/say2 \"a b\" n";
        assert_eq!(
            complete(&t, input, input.len()),
            (0, 12, vec!["now".to_owned()])
        );
    }

    #[test]
    fn the_server_is_asked_about_its_own_arguments_only() {
        let bool = || parser("brigadier:bool", &[]);
        let t = tree(vec![
            root(vec![1, 8]),
            literal("time", vec![2], false),
            literal("set", vec![3, 4, 5, 6, 7], false),
            literal("day", vec![], true),
            literal("night", vec![], true),
            literal("noon", vec![], true),
            literal("midnight", vec![], true),
            argument("freeze", bool(), vec![], true),
            literal("mode", vec![9, 10, 11], false),
            literal("on", vec![], true),
            asked("one", bool(), vec![], true),
            asked("other", bool(), vec![], true),
        ]);
        let texts = |texts: &[&str]| texts.iter().map(|&text| text.to_owned()).collect();
        for (input, caret, expected) in [
            (
                "/time set ",
                10,
                (
                    0,
                    10,
                    texts(&["day", "false", "midnight", "night", "noon", "true"]),
                ),
            ),
            ("/time set d", 11, (0, 10, texts(&["day"]))),
            ("/time se", 8, (0, 6, texts(&["set"]))),
            // A literal already typed in full isn't offered again.
            ("/time set", 9, (0, 0, texts(&[]))),
            // Mid-text, only the text up to the caret counts.
            ("/time s day", 7, (0, 6, texts(&["set"]))),
            ("/bogus foo", 10, (0, 0, texts(&[]))),
            // Two of its arguments, each asked about on its own.
            ("/mode ", 6, (2, 6, texts(&["on"]))),
        ] {
            assert_eq!(complete(&t, input, caret), expected, "{input:?}");
        }
        // Nothing is asked where a message goes on.
        let t = tree(vanilla_like());
        assert_eq!(complete(&t, "/msg Steve hel", 14).0, 0);
    }
}
