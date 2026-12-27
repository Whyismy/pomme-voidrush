//! Items with their components (`ItemParser`), and what asks for some
//! (`ItemPredicateArgument`).

use super::grammar::{Grammar, Hint};
use super::reader::{Read, Reader, SyntaxError};
use super::snbt;
use super::suggest::Builder;
use super::words::Words;

pub(super) const ITEM: &str = "minecraft:item";
const COMPONENT: &str = "minecraft:data_component_type";
const PREDICATE: &str = "minecraft:data_component_predicate_type";
/// What a predicate has besides the components.
const COUNT: &str = "minecraft:count";

/// The components that are never saved, so that no command can name them.
fn is_transient(component: &str) -> bool {
    matches!(
        component,
        "minecraft:additional_trade_cost"
            | "minecraft:creative_slot_lock"
            | "minecraft:map_post_processing"
    )
}

fn components(words: &Words) -> impl Iterator<Item = &str> {
    let all = words.entries(COMPONENT).unwrap_or_default();
    all.iter()
        .map(String::as_str)
        .filter(|component| !is_transient(component))
}

fn is_component(words: &Words, id: &str) -> bool {
    components(words).any(|component| component == id)
}

/// What can come where an item was read up to.
enum Next {
    Nothing,
    Item,
    Open,
    ComponentOrRemoval,
    Component,
    Assignment,
    MoreOrEnd,
}

struct ItemReader<'a, 'w> {
    reader: Reader<'a>,
    words: &'w Words,
    next: Next,
}

/// The `parse` of an `item_stack`.
pub(super) fn read_stack(reader: &mut Reader<'_>, words: &Words) -> Read {
    let mut item = ItemReader {
        reader: reader.clone(),
        words,
        next: Next::Item,
    };
    item.read()?;
    reader.cursor = item.reader.cursor;
    Ok(())
}

pub(super) fn suggest_stack(builder: &mut Builder<'_>, words: &Words) {
    let mut item = ItemReader {
        reader: builder.reader(),
        words,
        next: Next::Item,
    };
    // How far it got says what comes next.
    let _ = item.read();
    builder.move_to(item.reader.cursor);
    match item.next {
        Next::Nothing => {}
        Next::Item => builder.ids(words.entries(ITEM).unwrap_or_default()),
        Next::Open => builder.offer_at_once(&["["]),
        Next::ComponentOrRemoval => {
            builder.offer("!");
            builder.affixed_ids(components(words), "", "=");
        }
        Next::Component => builder.ids(components(words)),
        Next::Assignment => builder.offer_at_once(&["="]),
        Next::MoreOrEnd => builder.offer_at_once(&[",", "]"]),
    }
}

impl ItemReader<'_, '_> {
    fn read(&mut self) -> Read {
        let start = self.reader.cursor;
        let id = self.reader.read_id()?;
        if !self.words.has(ITEM, &id) {
            return Err(self
                .reader
                .error_at(start, "argument.item.id.invalid", vec![id]));
        }
        self.next = Next::Open;
        if self.reader.eat('[') {
            self.read_components()?;
        }
        Ok(())
    }

    fn read_components(&mut self) -> Read {
        self.next = Next::ComponentOrRemoval;
        let mut read = Vec::new();
        while !matches!(self.reader.peek(), None | Some(']')) {
            self.reader.skip_spaces();
            let is_removal = self.reader.eat('!');
            if is_removal {
                self.next = Next::Component;
            }
            let component = self.read_component()?;
            if read.contains(&component) {
                return Err(SyntaxError::anywhere(
                    "arguments.item.component.repeated",
                    vec![component],
                ));
            }
            read.push(component);
            if is_removal {
                self.next = Next::Nothing;
            } else {
                self.next = Next::Assignment;
                self.reader.skip_spaces();
                self.reader.expect('=')?;
                self.next = Next::Nothing;
                self.reader.skip_spaces();
                snbt::read_value(&mut self.reader)?;
            }
            self.reader.skip_spaces();
            self.next = Next::MoreOrEnd;
            if !self.reader.eat(',') {
                break;
            }
            self.reader.skip_spaces();
            self.next = Next::ComponentOrRemoval;
            if !self.reader.can_read() {
                return Err(self
                    .reader
                    .error("arguments.item.component.expected", Vec::new()));
            }
        }
        self.reader.expect(']')?;
        self.next = Next::Nothing;
        Ok(())
    }

    fn read_component(&mut self) -> Read<String> {
        if !self.reader.can_read() {
            return Err(self
                .reader
                .error("arguments.item.component.expected", Vec::new()));
        }
        let start = self.reader.cursor;
        let id = self.reader.read_id()?;
        if is_component(self.words, &id) {
            return Ok(id);
        }
        Err(self
            .reader
            .error_at(start, "arguments.item.component.unknown", vec![id]))
    }
}

/// The `parse` of an `item_predicate`.
pub(super) fn read_predicate(reader: &mut Reader<'_>, words: &Words) -> Read {
    let mut grammar = Grammar::new(reader.clone());
    let read = grammar.predicate(words);
    reader.cursor = grammar.mark();
    grammar.result(read)
}

pub(super) fn suggest_predicate(builder: &mut Builder<'_>, words: &Words) {
    let mut grammar = Grammar::new(builder.reader());
    let is_read = grammar.predicate(words).is_some();
    let (at, hints) = grammar.hints(is_read);
    builder.move_to(at);
    builder.hints(&hints, words);
}

/// The ids there are for `hint`.
pub(super) fn hinted_ids(hint: Hint, words: &Words) -> Vec<&str> {
    let all = |registry| words.entries(registry).unwrap_or_default().iter();
    match hint {
        Hint::Item => all(ITEM).map(String::as_str).collect(),
        Hint::ItemTag => words.tags(ITEM).iter().map(|tag| tag.id.as_str()).collect(),
        Hint::Component => [COUNT].into_iter().chain(components(words)).collect(),
        Hint::Predicate => [COUNT]
            .into_iter()
            .chain(all(PREDICATE).map(String::as_str))
            .collect(),
        Hint::Nothing | Hint::Chars(_) | Hint::Operation => Vec::new(),
    }
}

impl Grammar<'_> {
    fn predicate(&mut self, words: &Words) -> Option<()> {
        let start = self.mark();
        if self.optional(|it| it.item_kind(words)).is_some() {
            let end = self.mark();
            if self.chars("[") {
                self.optional(|it| it.conditions(words));
                return self.chars("]").then_some(());
            }
            self.restore(end);
            return Some(());
        }
        self.restore(start);
        None
    }

    /// An id that is one of `hint`'s, `error` being what it is otherwise.
    fn known(&mut self, hint: Hint, words: &Words, error: &'static str) -> Option<()> {
        self.reader.skip_spaces();
        let start = self.mark();
        let id = match self.reader.read_id() {
            Ok(id) if self.mark() > start => id,
            _ => {
                let error = SyntaxError::at("argument.id.invalid", start);
                self.fail(start, hint, error);
                return None;
            }
        };
        let is_known = match hint {
            Hint::Item => words.has(ITEM, &id),
            Hint::ItemTag => words.has_tag(ITEM, &id),
            Hint::Component => id == COUNT || is_component(words, &id),
            // Whether a component is there can be asked as well.
            _ => id == COUNT || words.has(PREDICATE, &id) || words.has(COMPONENT, &id),
        };
        if !is_known {
            let error = self.reader.error(error, vec![id]);
            self.fail(start, hint, error);
        }
        is_known.then_some(())
    }

    fn item_kind(&mut self, words: &Words) -> Option<()> {
        let start = self.mark();
        if self
            .known(Hint::Item, words, "argument.item.id.invalid")
            .is_some()
        {
            return Some(());
        }
        self.restore(start);
        if self.chars("#") {
            return self.known(Hint::ItemTag, words, "arguments.item.tag.unknown");
        }
        self.restore(start);
        self.chars("*").then_some(())
    }

    fn conditions(&mut self, words: &Words) -> Option<()> {
        self.alternatives(words)?;
        self.optional(|it| it.chars(",").then(|| it.conditions(words))?);
        Some(())
    }

    fn alternatives(&mut self, words: &Words) -> Option<()> {
        self.term(words)?;
        self.optional(|it| it.chars("|").then(|| it.alternatives(words))?);
        Some(())
    }

    fn term(&mut self, words: &Words) -> Option<()> {
        let start = self.mark();
        if self.test(words).is_some() {
            return Some(());
        }
        self.restore(start);
        self.chars("!").then(|| self.test(words))?
    }

    fn test(&mut self, words: &Words) -> Option<()> {
        const UNKNOWN: &str = "arguments.item.component.unknown";
        let start = self.mark();
        if self.known(Hint::Component, words, UNKNOWN).is_some() && self.chars("=") {
            return self.value();
        }
        self.restore(start);
        let unknown = "arguments.item.predicate.unknown";
        if self.known(Hint::Predicate, words, unknown).is_some() && self.chars("~") {
            return self.value();
        }
        self.restore(start);
        self.known(Hint::Component, words, UNKNOWN)
    }

    /// A value, by a reader of its own (`TagParseRule`).
    fn value(&mut self) -> Option<()> {
        self.reader.skip_spaces();
        let start = self.mark();
        match snbt::read_value(&mut self.reader) {
            Ok(_) => Some(()),
            Err(error) => {
                self.fail(start, Hint::Nothing, error);
                None
            }
        }
    }
}
