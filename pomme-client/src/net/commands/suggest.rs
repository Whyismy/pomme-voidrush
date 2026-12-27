//! What could be typed next, as each argument type has it.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use super::arguments::{
    ANCHORS, COLORS, GAME_MODES, HEIGHTMAPS, MIRRORS, OPERATIONS, PARTICLE, Parser, ROTATIONS,
    SWINGS, TIME_UNITS, criteria, scoreboard_slots, slots,
};
use super::grammar::{Grammar, Hint};
use super::reader::Reader;
use super::tree::Source;
use super::words::Words;
use super::{block_state, item, selector, snbt};
use crate::chat_component::Component;
use crate::ui::chat::ChatSuggestion;

/// The post effects the client comes with.
const POST_EFFECTS: [&str; 5] = [
    "minecraft:blur",
    "minecraft:creeper",
    "minecraft:entity_outline",
    "minecraft:invert",
    "minecraft:spider",
];

/// Who and what is around, for the arguments that name it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Known {
    /// The names of the players that are online.
    pub players: Vec<String>,
    pub teams: Vec<String>,
    /// The UUID of the entity the player looks at.
    pub entity: Option<String>,
    /// The block the player looks at.
    pub block: Option<[i32; 3]>,
    /// Where on it.
    pub point: Option<[f64; 3]>,
    pub levels: Vec<String>,
    /// The sounds the client and its packs have.
    pub sounds: Arc<[String]>,
    /// The player may use selectors, as operators may.
    pub selectors: bool,
}

/// What could replace the text in `range`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Suggestions {
    pub range: Range<usize>,
    pub options: Vec<ChatSuggestion>,
}

#[derive(Clone, Debug)]
struct Suggestion {
    range: Range<usize>,
    text: String,
    tooltip: Option<Component>,
    number: Option<i32>,
}

/// The names of `names` that go on with the last word of `typed`, which
/// starts at `start`.
pub fn suggest_names<'a>(
    typed: &str,
    start: usize,
    names: impl IntoIterator<Item = &'a String>,
) -> Suggestions {
    let mut builder = Builder::new(typed, start);
    builder.names(names);
    builder.finish().into_suggestions()
}

/// Brigadier's `SuggestionsBuilder`, with the text up to the caret.
pub(super) struct Builder<'a> {
    input: &'a str,
    start: usize,
    found: Vec<Suggestion>,
}

impl<'a> Builder<'a> {
    pub(super) fn new(input: &'a str, start: usize) -> Self {
        Self {
            input,
            start,
            found: Vec::new(),
        }
    }

    pub(super) fn reader(&self) -> Reader<'a> {
        Reader::new(self.input, self.start)
    }

    pub(super) fn typed(&self) -> &'a str {
        &self.input[self.start..]
    }

    /// What is offered next replaces the text from `start` on.
    pub(super) fn move_to(&mut self, start: usize) {
        self.start = start;
    }

    pub(super) fn offer(&mut self, text: &str) {
        self.offer_with(text, None);
    }

    /// Offers `text` with the translation of `meaning` for a tooltip.
    pub(super) fn offer_described(&mut self, text: &str, meaning: &str) {
        self.offer_with(text, Some(Component::translate(meaning, Vec::new())));
    }

    fn offer_with(&mut self, text: &str, tooltip: Option<Component>) {
        if text != self.typed() {
            self.found.push(Suggestion {
                range: self.start..self.input.len(),
                text: text.to_owned(),
                tooltip,
                number: None,
            });
        }
    }

    pub(super) fn offer_number(&mut self, number: i32) {
        self.found.push(Suggestion {
            range: self.start..self.input.len(),
            text: number.to_string(),
            tooltip: None,
            number: Some(number),
        });
    }

    pub(super) fn offer_all(&mut self, texts: &[&str]) {
        for text in texts {
            self.offer(text);
        }
    }

    /// Offers `texts` as long as nothing is typed.
    pub(super) fn offer_at_once(&mut self, texts: &[&str]) {
        if self.typed().is_empty() {
            self.offer_all(texts);
        }
    }

    /// `SharedSuggestionProvider.suggest`.
    pub(super) fn names(&mut self, names: impl IntoIterator<Item = impl AsRef<str>>) {
        let typed = self.typed().to_lowercase();
        for name in names {
            let name = name.as_ref();
            if has_part(&name.to_lowercase(), &typed) {
                self.offer(name);
            }
        }
    }

    /// `SharedSuggestionProvider.suggestResource`.
    pub(super) fn ids(&mut self, ids: impl IntoIterator<Item = impl AsRef<str>>) {
        self.affixed_ids(ids, "", "");
    }

    /// Ids with a mark before them, and something after them.
    pub(super) fn affixed_ids(
        &mut self,
        ids: impl IntoIterator<Item = impl AsRef<str>>,
        prefix: &str,
        suffix: &str,
    ) {
        let typed = self.typed().to_lowercase();
        let mut typed = typed.as_str();
        if !prefix.is_empty() && !typed.is_empty() {
            let mut marks = typed.chars().zip(prefix.chars());
            let shared = marks.by_ref().take_while(|(typed, mark)| typed == mark);
            // The marks are all ASCII.
            typed = match shared.count() {
                0 => return,
                shared => &typed[shared..],
            };
        }
        for id in ids {
            let id = id.as_ref();
            let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
            let fits = if typed.contains(':') {
                has_part(id, typed)
            } else {
                has_part(namespace, typed) || has_part(path, typed)
            };
            if fits {
                self.offer(&format!("{prefix}{id}{suffix}"));
            }
        }
    }

    /// What a grammar could have gone on with.
    pub(super) fn hints(&mut self, hints: &[Hint], words: &Words) {
        for &hint in hints {
            match hint {
                Hint::Chars(any) => self.names(any.chars().map(String::from)),
                Hint::Operation => self.names(snbt::OPERATIONS),
                hint => self.ids(item::hinted_ids(hint, words)),
            }
        }
    }

    fn grammar(&mut self, words: &Words, read: impl FnOnce(&mut Grammar<'a>) -> bool) {
        let mut grammar = Grammar::new(self.reader());
        let is_read = read(&mut grammar);
        let (at, hints) = grammar.hints(is_read);
        self.move_to(at);
        self.hints(&hints, words);
    }

    /// `Suggestions.create`, for all that were found: `input` is the whole
    /// text.
    pub(super) fn finish(self) -> Found {
        Found::of(self.input, self.found)
    }

    fn coordinates(&mut self, looked_at: Option<[String; 3]>, parser: &Parser, words: &Words) {
        let typed = self.typed();
        let [x, y, z] = if typed.starts_with('^') {
            ["^"; 3].map(String::from)
        } else {
            looked_at.unwrap_or_else(|| ["~"; 3].map(String::from))
        };
        let is_flat = matches!(parser, Parser::ColumnPos | Parser::Vec2);
        let rest = if is_flat { vec![x, z] } else { vec![x, y, z] };
        // Java's `split` leaves out the empty ones at the end.
        let mut whole = typed.trim_end_matches(' ').to_owned();
        let given = if whole.is_empty() {
            0
        } else {
            whole.split(' ').count()
        };
        if given >= rest.len() || whole.is_empty() && !typed.is_empty() {
            return;
        }
        let mut steps = Vec::new();
        for next in &rest[given..] {
            if !whole.is_empty() {
                whole.push(' ');
            }
            whole += next;
            steps.push(whole.clone());
        }
        let is_valid = parser
            .read(&mut Reader::new(&whole, 0), words, false)
            .is_ok();
        if is_valid {
            self.names(steps);
        }
    }

    /// `ArgumentCommandNode.listSuggestions` for the argument type. False if
    /// the server is to be asked.
    pub(super) fn argument(&mut self, parser: &Parser, words: &Words, known: &Known) -> bool {
        match parser {
            Parser::Bool => {
                let typed = self.typed().to_lowercase();
                for value in ["true", "false"] {
                    if value.starts_with(&typed) {
                        self.offer(value);
                    }
                }
            }
            Parser::Entity { is_player, .. } => {
                let entity = known.entity.as_ref().filter(|_| !is_player);
                let names: Vec<&str> = known
                    .players
                    .iter()
                    .chain(entity)
                    .map(String::as_str)
                    .collect();
                selector::suggest(self, words, known.selectors, &names);
            }
            Parser::GameProfile => {
                let names: Vec<&str> = known.players.iter().map(String::as_str).collect();
                selector::suggest(self, words, known.selectors, &names);
            }
            Parser::BlockPos | Parser::ColumnPos => {
                let block = known.block.map(|block| block.map(|axis| axis.to_string()));
                self.coordinates(block, parser, words);
            }
            Parser::Vec3 | Parser::Vec2 => {
                let point = known.point.map(|point| point.map(two_places));
                self.coordinates(point, parser, words);
            }
            Parser::BlockState => block_state::suggest(self, words, false),
            Parser::BlockPredicate => block_state::suggest(self, words, true),
            Parser::ItemStack => item::suggest_stack(self, words),
            Parser::ItemPredicate => item::suggest_predicate(self, words),
            Parser::Component | Parser::Style | Parser::NbtTag => {
                self.grammar(words, |grammar| grammar.literal().is_some());
            }
            Parser::TeamColor => {
                self.names(COLORS);
                if words.protocol < 776 {
                    self.names(["reset"]);
                }
            }
            Parser::HexColor => self.names(["F00", "FF0000"]),
            Parser::ObjectiveCriteria => self.names(criteria(words)),
            Parser::Operation => self.names(OPERATIONS),
            Parser::Particle => self.ids(words.entries(PARTICLE).unwrap_or_default()),
            Parser::ScoreboardSlot => self.names(scoreboard_slots()),
            Parser::Team => self.names(&known.teams),
            Parser::ItemSlot => {
                let single = slots(words.protocol).filter(|(_, is_one)| *is_one);
                self.names(single.map(|(name, _)| name));
            }
            Parser::ItemSlots => self.names(slots(words.protocol).map(|(name, _)| name)),
            Parser::EntityAnchor => self.names(ANCHORS),
            Parser::Dimension => self.ids(&known.levels),
            Parser::GameMode => self.names(GAME_MODES),
            Parser::Time { .. } => {
                let mut reader = self.reader();
                if reader.read_number::<f32>().is_ok() {
                    self.move_to(reader.cursor);
                    self.names(TIME_UNITS);
                }
            }
            Parser::TemplateMirror => self.names(MIRRORS),
            Parser::TemplateRotation => self.names(ROTATIONS),
            Parser::Heightmap => self.names(HEIGHTMAPS),
            Parser::SwingAnimation => self.names(SWINGS),
            Parser::Objective => return false,
            Parser::Resource(registry)
            | Parser::ResourceKey(registry)
            | Parser::ResourceSelector(registry) => return self.registry(registry, false, words),
            Parser::ResourceOrTag(registry) | Parser::ResourceOrTagKey(registry) => {
                return self.registry(registry, true, words);
            }
            Parser::IdOrInline(registry) => return self.registry(registry, false, words),
            Parser::SlotSource => return self.registry("minecraft:slot_source", false, words),
            Parser::Float(_)
            | Parser::Double(_)
            | Parser::Integer(_)
            | Parser::Long(_)
            | Parser::String(_)
            | Parser::Rotation
            | Parser::Angle
            | Parser::Message
            | Parser::NbtCompound
            | Parser::NbtPath
            | Parser::ScoreHolder { .. }
            | Parser::Swizzle
            | Parser::Identifier
            | Parser::Function
            | Parser::IntRange
            | Parser::FloatRange
            | Parser::Uuid => {}
        }
        true
    }

    /// The entries of a registry, if the client has it.
    fn registry(&mut self, registry: &str, has_tags: bool, words: &Words) -> bool {
        let Some(ids) = words.entries(registry) else {
            return false;
        };
        if has_tags {
            let tags = words.tags(registry).iter().map(|tag| &tag.id);
            self.affixed_ids(tags, "#", "");
        }
        self.ids(ids);
        true
    }

    /// What the node says to suggest in place of its type's. False if the
    /// server is to be asked.
    pub(super) fn from_source(&mut self, source: Source, words: &Words, known: &Known) -> bool {
        match source {
            Source::Server => return false,
            Source::Sounds => self.ids(known.sounds.iter()),
            Source::Effects => self.ids(POST_EFFECTS),
            Source::Entities => {
                let kinds = words.entries("minecraft:entity_type").unwrap_or_default();
                self.ids(kinds.iter().filter(|kind| {
                    !matches!(
                        kind.as_str(),
                        "minecraft:fishing_bobber" | "minecraft:player"
                    )
                }));
            }
        }
        true
    }
}

/// `SharedSuggestionProvider.matchesSubStr`: `name`, or a part of it, starts
/// with what was typed.
fn has_part(name: &str, typed: &str) -> bool {
    let mut rest = name;
    while !rest.starts_with(typed) {
        match rest.find(['.', '_', '/']) {
            Some(at) => rest = &rest[at + 1..],
            None => return false,
        }
    }
    true
}

/// Java's `%.2f`, which rounds the number as it would be written, a half up.
fn two_places(number: f64) -> String {
    let digits = number.abs().to_string();
    let (whole, fraction) = digits.split_once('.').unwrap_or((&digits, ""));
    let fraction = format!("{fraction:0<3}");
    let hundredths: i128 = format!("{whole}{}", &fraction[..2]).parse().unwrap_or(0);
    let hundredths = hundredths + i128::from(fraction.as_bytes()[2] >= b'5');
    let sign = if number.is_sign_negative() { "-" } else { "" };
    format!("{sign}{}.{:02}", hundredths / 100, hundredths % 100)
}

/// The suggestions of one argument, or of several together.
#[derive(Clone, Debug, Default)]
pub(super) struct Found {
    range: Range<usize>,
    list: Vec<Suggestion>,
}

impl Found {
    /// `Suggestions.create`.
    fn of(input: &str, found: Vec<Suggestion>) -> Self {
        let start = found.iter().map(|one| one.range.start).min();
        let end = found.iter().map(|one| one.range.end).max();
        let (Some(start), Some(end)) = (start, end) else {
            return Self::default();
        };
        let mut list: Vec<(String, Suggestion)> = found
            .into_iter()
            .map(|mut one| {
                let before = input.get(start..one.range.start).unwrap_or_default();
                let after = input.get(one.range.end..end).unwrap_or_default();
                if one.range != (start..end) {
                    one.text = format!("{before}{}{after}", one.text);
                    one.number = None;
                    one.range = start..end;
                }
                (one.text.to_lowercase(), one)
            })
            .collect();
        // Numbers go by their size, among themselves.
        list.sort_by(
            |(a, first), (b, second)| match (first.number, second.number) {
                (Some(a), Some(b)) => a.cmp(&b),
                _ => a.cmp(b),
            },
        );
        let mut seen: HashMap<String, Vec<Option<Component>>> = HashMap::new();
        let list = list
            .into_iter()
            .map(|(_, one)| one)
            .filter(|one| {
                let tooltips = seen.entry(one.text.clone()).or_default();
                let is_new = !tooltips.contains(&one.tooltip);
                if is_new {
                    tooltips.push(one.tooltip.clone());
                }
                is_new
            })
            .collect();
        Self {
            range: start..end,
            list,
        }
    }

    /// `Suggestions.merge`.
    pub(super) fn merge(input: &str, mut all: Vec<Self>) -> Self {
        if all.len() == 1 {
            return all.remove(0);
        }
        Self::of(
            input,
            all.into_iter().flat_map(|found| found.list).collect(),
        )
    }

    pub(super) fn into_suggestions(self) -> Suggestions {
        let options = self.list.into_iter().map(|one| ChatSuggestion {
            text: one.text,
            tooltip: one.tooltip,
        });
        Suggestions {
            range: self.range,
            options: options.collect(),
        }
    }
}

impl From<Suggestions> for Found {
    fn from(suggestions: Suggestions) -> Self {
        let Suggestions { range, options } = suggestions;
        let list = options.into_iter().map(|one| Suggestion {
            range: range.clone(),
            text: one.text,
            tooltip: one.tooltip,
            number: None,
        });
        Self {
            list: list.collect(),
            range,
        }
    }
}
