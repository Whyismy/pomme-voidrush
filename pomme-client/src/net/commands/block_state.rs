//! Blocks with their properties and NBT (`BlockStateParser`).

use super::reader::{Read, Reader, SyntaxError};
use super::snbt;
use super::suggest::Builder;
use super::words::{BlockWords, Words};

const BLOCK: &str = "minecraft:block";

/// What can come where a block was read up to.
enum Next {
    Nothing,
    Block,
    Tag,
    PropertiesOrNbt,
    PropertyOrEnd,
    Property,
    Assignment,
    /// A value of the property.
    Value(String),
    MoreOrEnd,
    Nbt,
}

struct BlockReader<'a, 'w> {
    reader: Reader<'a>,
    words: &'w Words,
    /// It asks for blocks, so that a tag will do.
    is_predicate: bool,
    is_tag: bool,
    /// The block that was read, or those of its tag.
    blocks: Vec<&'w BlockWords>,
    id: String,
    /// The properties that were given.
    given: Vec<String>,
    next: Next,
}

/// The `parse` of a `block_state`, or of a `block_predicate`.
pub(super) fn read(reader: &mut Reader<'_>, words: &Words, is_predicate: bool) -> Read {
    let mut block = BlockReader::new(reader.clone(), words, is_predicate);
    block.read()?;
    reader.cursor = block.reader.cursor;
    Ok(())
}

pub(super) fn suggest(builder: &mut Builder<'_>, words: &Words, is_predicate: bool) {
    let mut block = BlockReader::new(builder.reader(), words, is_predicate);
    // How far it got says what comes next.
    let _ = block.read();
    builder.move_to(block.reader.cursor);
    block.suggest(builder);
}

impl<'a, 'w> BlockReader<'a, 'w> {
    fn new(reader: Reader<'a>, words: &'w Words, is_predicate: bool) -> Self {
        Self {
            reader,
            words,
            is_predicate,
            is_tag: false,
            blocks: Vec::new(),
            id: String::new(),
            given: Vec::new(),
            next: Next::Block,
        }
    }

    fn read(&mut self) -> Read {
        self.is_tag = self.reader.peek() == Some('#');
        if self.is_tag {
            self.read_tag()?;
        } else {
            self.read_block()?;
        }
        self.next = Next::PropertiesOrNbt;
        if self.reader.eat('[') {
            self.read_properties()?;
            self.next = Next::Nbt;
        }
        if self.reader.peek() == Some('{') {
            self.next = Next::Nothing;
            let start = self.reader.cursor;
            snbt::read_compound(&mut self.reader).inspect_err(|_| self.reader.cursor = start)?;
        }
        Ok(())
    }

    fn read_tag(&mut self) -> Read {
        if !self.is_predicate {
            return Err(self
                .reader
                .error("argument.block.tag.disallowed", Vec::new()));
        }
        let start = self.reader.cursor;
        self.reader.cursor += 1;
        self.next = Next::Tag;
        self.id = self.reader.read_id()?;
        if !self.words.has_tag(BLOCK, &self.id) {
            let id = vec![self.id.clone()];
            return Err(self
                .reader
                .error_at(start, "arguments.block.tag.unknown", id));
        }
        self.blocks = self.words.tagged_blocks(&self.id);
        Ok(())
    }

    fn read_block(&mut self) -> Read {
        let start = self.reader.cursor;
        self.id = self.reader.read_id()?;
        let block = self.words.block(&self.id);
        if block.is_none() {
            let id = vec![self.id.clone()];
            return Err(self.reader.error_at(start, "argument.block.id.invalid", id));
        }
        self.blocks = block.into_iter().collect();
        Ok(())
    }

    /// The values `property` has in the blocks that have it.
    fn values(&self, property: &str) -> impl Iterator<Item = &'w Vec<String>> {
        let blocks = self.blocks.iter();
        blocks
            .flat_map(|block| &block.properties)
            .filter(move |(name, _)| name == property)
            .map(|(_, values)| values)
    }

    fn unclosed(&self) -> SyntaxError {
        self.reader
            .error("argument.block.property.unclosed", Vec::new())
    }

    fn read_properties(&mut self) -> Read {
        self.next = Next::PropertyOrEnd;
        self.reader.skip_spaces();
        // Where the last value began, if the text ends with it.
        let mut last_value = None;
        while !matches!(self.reader.peek(), None | Some(']')) {
            self.reader.skip_spaces();
            let start = self.reader.cursor;
            let property = self.reader.read_string()?;
            let shown = || vec![self.id.clone(), property.clone()];
            let error = if !self.is_tag && self.values(&property).next().is_none() {
                "argument.block.property.unknown"
            } else if self.given.contains(&property) {
                "argument.block.property.duplicate"
            } else {
                ""
            };
            if !error.is_empty() {
                let shown = shown();
                return Err(self.reader.error_at(start, error, shown));
            }
            self.reader.skip_spaces();
            if !self.is_tag {
                self.next = Next::Assignment;
            }
            if !self.reader.eat('=') {
                let shown = shown();
                let at = if self.is_tag {
                    start
                } else {
                    self.reader.cursor
                };
                let error = "argument.block.property.novalue";
                return Err(self.reader.error_at(at, error, shown));
            }
            self.reader.skip_spaces();
            self.next = Next::Value(property.clone());
            let start = self.reader.cursor;
            let value = self.reader.read_string()?;
            if !self.is_tag && !self.values(&property).any(|values| is_one(values, &value)) {
                let shown = vec![self.id.clone(), property, value];
                let error = "argument.block.property.invalid";
                return Err(self.reader.error_at(start, error, shown));
            }
            self.given.push(property);
            if !self.is_tag {
                self.next = Next::MoreOrEnd;
            }
            self.reader.skip_spaces();
            last_value = Some(start);
            match self.reader.peek() {
                None | Some(']') => {}
                Some(',') => {
                    self.reader.cursor += 1;
                    self.next = Next::Property;
                    last_value = None;
                }
                Some(_) => return Err(self.unclosed()),
            }
        }
        if !self.reader.eat(']') {
            if let Some(start) = last_value.filter(|_| self.is_tag) {
                self.reader.cursor = start;
            }
            return Err(self.unclosed());
        }
        Ok(())
    }

    /// The properties there are besides those given.
    fn more(&self) -> impl Iterator<Item = &'w String> {
        let blocks = self.blocks.iter();
        blocks
            .flat_map(|block| &block.properties)
            .map(|(name, _)| name)
            .filter(|&name| !self.given.contains(name))
    }

    fn suggest(&self, builder: &mut Builder<'_>) {
        let has_entity = self.blocks.iter().any(|block| block.has_entity);
        match &self.next {
            Next::Nothing => {}
            Next::Block => {
                let tags = self.words.tags(BLOCK).iter().map(|tag| &tag.id);
                if self.is_predicate {
                    builder.affixed_ids(tags, "#", "");
                }
                builder.ids(self.words.entries(BLOCK).unwrap_or_default());
            }
            Next::Tag => {
                let tags = self.words.tags(BLOCK).iter().map(|tag| &tag.id);
                builder.affixed_ids(tags, "#", "");
            }
            Next::PropertiesOrNbt => {
                if self.blocks.iter().any(|block| !block.properties.is_empty()) {
                    builder.offer_at_once(&["["]);
                }
                if has_entity {
                    builder.offer_at_once(&["{"]);
                }
            }
            Next::PropertyOrEnd => {
                builder.offer_at_once(&["]"]);
                self.suggest_properties(builder);
            }
            Next::Property => self.suggest_properties(builder),
            Next::Assignment => builder.offer_at_once(&["="]),
            Next::Value(property) => {
                for value in self.values(property).flatten() {
                    match value.parse() {
                        Ok(number) => builder.offer_number(number),
                        Err(_) => builder.offer(value),
                    }
                }
                if self.is_tag {
                    if self.more().next().is_some() {
                        builder.offer(",");
                    }
                    builder.offer("]");
                }
            }
            Next::MoreOrEnd => {
                builder.offer_at_once(&["]"]);
                if self.more().next().is_some() {
                    builder.offer_at_once(&[","]);
                }
            }
            Next::Nbt => {
                if has_entity {
                    builder.offer_at_once(&["{"]);
                }
            }
        }
    }

    fn suggest_properties(&self, builder: &mut Builder<'_>) {
        let typed = builder.typed().to_lowercase();
        for name in self.more().filter(|name| name.starts_with(&typed)) {
            builder.offer(&format!("{name}="));
        }
    }
}

/// Numbers are the same however they are written.
fn is_one(values: &[String], value: &str) -> bool {
    let is_number = values.iter().all(|value| value.parse::<i32>().is_ok());
    match value.parse::<i32>() {
        Ok(number) if is_number => values.contains(&number.to_string()),
        _ => values.iter().any(|known| known == value),
    }
}
