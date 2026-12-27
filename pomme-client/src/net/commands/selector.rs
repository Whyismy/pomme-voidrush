//! Who a command is for (`EntitySelectorParser`): a name, a UUID, or `@a` and
//! its likes with their options.

use super::arguments::{GAME_MODES, read_range};
use super::reader::{Read, Reader, is_uuid, java_len};
use super::snbt;
use super::suggest::Builder;
use super::words::Words;

const ENTITY_TYPE: &str = "minecraft:entity_type";
/// Each with what it stands for.
const SELECTORS: [(&str, &str); 6] = [
    ("@p", "argument.entity.selector.nearestPlayer"),
    ("@a", "argument.entity.selector.allPlayers"),
    ("@r", "argument.entity.selector.randomPlayer"),
    ("@s", "argument.entity.selector.self"),
    ("@e", "argument.entity.selector.allEntities"),
    ("@n", "argument.entity.selector.nearestEntity"),
];
const ORDERS: [&str; 4] = ["nearest", "furthest", "random", "arbitrary"];

/// What was read.
pub(super) struct Selector {
    pub(super) is_single: bool,
    pub(super) has_entities: bool,
    /// It is `@s`.
    pub(super) is_self: bool,
}

/// What can come where a selector was read up to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Next {
    Nothing,
    NameOrSelector,
    Name,
    /// What comes after the `@`.
    Selector,
    Open,
    Option,
    MoreOrEnd,
    Order,
    GameMode,
    Type,
}

/// How an option that takes `!value` as well was given so far.
#[derive(Default)]
struct Given {
    /// By a value it has to be.
    is_single: bool,
    /// By values it can't be, or tags.
    is_multiple: bool,
    tags: Vec<String>,
}

impl Given {
    fn takes(&self, is_inverted: bool) -> bool {
        !self.is_single && (is_inverted || !self.is_multiple)
    }

    fn add(&mut self, is_inverted: bool) {
        if is_inverted {
            self.is_multiple = true;
        } else {
            self.is_single = true;
        }
    }
}

struct SelectorReader<'a, 'w> {
    reader: Reader<'a>,
    words: &'w Words,
    start: usize,
    /// The player may use selectors.
    is_allowed: bool,
    next: Next,
    selector: Selector,
    /// The options that can be given once, of those that were.
    once: Vec<&'static str>,
    name: Given,
    game_mode: Given,
    team: Given,
    kind: Given,
}

const OPTIONS: [&str; 21] = [
    "name",
    "distance",
    "level",
    "x",
    "y",
    "z",
    "dx",
    "dy",
    "dz",
    "x_rotation",
    "y_rotation",
    "limit",
    "sort",
    "gamemode",
    "team",
    "type",
    "tag",
    "nbt",
    "scores",
    "advancements",
    "predicate",
];

/// The `parse` of an entity.
pub(super) fn read(reader: &mut Reader<'_>, words: &Words, is_allowed: bool) -> Read<Selector> {
    let mut selector = SelectorReader::new(reader.clone(), words, is_allowed);
    let read = selector.read();
    reader.cursor = selector.reader.cursor;
    read.map(|()| selector.selector)
}

pub(super) fn suggest(builder: &mut Builder<'_>, words: &Words, is_allowed: bool, names: &[&str]) {
    let mut read = SelectorReader::new(builder.reader(), words, is_allowed);
    // How far it got says what comes next.
    let _ = read.read();
    builder.move_to(read.reader.cursor);
    match read.next {
        Next::Nothing => {}
        Next::NameOrSelector => {
            builder.names(names);
            if is_allowed {
                offer_selectors(builder);
            }
        }
        Next::Name => {
            builder.move_to(read.start);
            builder.names(names);
        }
        Next::Selector => {
            builder.move_to(read.reader.cursor - 1);
            offer_selectors(builder);
        }
        Next::Open => builder.offer("["),
        Next::Option => {
            let typed = builder.typed().to_lowercase();
            for option in OPTIONS {
                if option.starts_with(&typed) && read.is_usable(option) {
                    let meaning = format!("argument.entity.options.{option}.description");
                    builder.offer_described(&format!("{option}="), &meaning);
                }
            }
        }
        Next::MoreOrEnd => builder.offer_all(&[",", "]"]),
        Next::Order => builder.names(&ORDERS),
        Next::GameMode => read.suggest_game_modes(builder),
        Next::Type => read.suggest_types(builder),
    }
}

impl<'a, 'w> SelectorReader<'a, 'w> {
    fn new(reader: Reader<'a>, words: &'w Words, is_allowed: bool) -> Self {
        Self {
            start: reader.cursor,
            reader,
            words,
            is_allowed,
            next: Next::NameOrSelector,
            selector: Selector {
                is_single: true,
                has_entities: false,
                is_self: false,
            },
            once: Vec::new(),
            name: Given::default(),
            game_mode: Given::default(),
            team: Given::default(),
            kind: Given::default(),
        }
    }

    /// 26.2 made the options that can be inverted one like the other.
    fn is_uniform(&self) -> bool {
        self.words.protocol >= 776
    }

    fn read(&mut self) -> Read {
        if self.reader.peek() != Some('@') {
            return self.read_name();
        }
        if !self.is_allowed {
            return Err(self
                .reader
                .error("argument.entity.selector.not_allowed", Vec::new()));
        }
        self.reader.cursor += 1;
        self.next = Next::Selector;
        let Some(letter) = self.reader.peek() else {
            return Err(self
                .reader
                .error("argument.entity.selector.missing", Vec::new()));
        };
        let (is_single, has_entities, is_self) = match letter {
            'p' | 'r' => (true, false, false),
            'a' => (false, false, false),
            's' => (true, true, true),
            'e' => (false, true, false),
            'n' => (true, true, false),
            _ => {
                let selector = vec![format!("@{letter}")];
                return Err(self
                    .reader
                    .error("argument.entity.selector.unknown", selector));
            }
        };
        self.reader.cursor += 1;
        self.selector = Selector {
            is_single,
            has_entities,
            is_self,
        };
        if matches!(letter, 'p' | 'a' | 'r') && !self.is_uniform() {
            self.kind.is_single = true;
        }
        self.next = Next::Open;
        if self.reader.eat('[') {
            self.read_options()?;
        }
        Ok(())
    }

    fn read_name(&mut self) -> Read {
        if self.reader.can_read() {
            self.next = Next::Name;
        }
        let name = self.reader.read_string()?;
        if is_uuid(&name) {
            self.selector.has_entities = true;
        } else if name.is_empty() || java_len(&name) > 16 {
            return Err(self
                .reader
                .error_at(self.start, "argument.entity.invalid", Vec::new()));
        }
        Ok(())
    }

    fn read_options(&mut self) -> Read {
        self.next = Next::Option;
        self.reader.skip_spaces();
        while !matches!(self.reader.peek(), None | Some(']')) {
            self.reader.skip_spaces();
            let start = self.reader.cursor;
            let name = self.reader.read_string()?;
            let Some(&option) = OPTIONS.iter().find(|&&option| option == name) else {
                return Err(self.reader.error_at(
                    start,
                    "argument.entity.options.unknown",
                    vec![name],
                ));
            };
            if !self.is_usable(option) {
                let at = if self.is_uniform() {
                    start
                } else {
                    self.reader.cursor
                };
                return Err(self.inapplicable(at, option));
            }
            self.reader.skip_spaces();
            if !self.reader.eat('=') {
                return Err(self.reader.error_at(
                    start,
                    "argument.entity.options.valueless",
                    vec![name],
                ));
            }
            self.reader.skip_spaces();
            self.next = Next::Nothing;
            self.read_option(option)?;
            self.reader.skip_spaces();
            self.next = Next::MoreOrEnd;
            match self.reader.peek() {
                Some(',') => {
                    self.reader.cursor += 1;
                    self.next = Next::Option;
                }
                None | Some(']') => break,
                Some(_) => return Err(self.unterminated()),
            }
        }
        if !self.reader.eat(']') {
            return Err(self.unterminated());
        }
        self.next = Next::Nothing;
        Ok(())
    }

    fn unterminated(&self) -> super::reader::SyntaxError {
        self.reader
            .error("argument.entity.options.unterminated", Vec::new())
    }

    fn inapplicable(&mut self, start: usize, option: &str) -> super::reader::SyntaxError {
        self.reader.error_at(
            start,
            "argument.entity.options.inapplicable",
            vec![option.to_owned()],
        )
    }

    fn is_usable(&self, option: &'static str) -> bool {
        match option {
            "name" => !self.name.is_single,
            "gamemode" => !self.game_mode.is_single,
            "team" => !self.team.is_single,
            "type" => !self.kind.is_single,
            "tag" | "nbt" | "predicate" => true,
            "limit" | "sort" if self.selector.is_self => false,
            _ => !self.once.contains(&option),
        }
    }

    /// `shouldInvertValue`, and `isTag` for `#`.
    fn has_mark(&mut self, mark: char) -> bool {
        self.reader.skip_spaces();
        let has_it = self.reader.eat(mark);
        if has_it {
            self.reader.skip_spaces();
        }
        has_it
    }

    fn read_option(&mut self, option: &'static str) -> Read {
        let start = self.reader.cursor;
        match option {
            "name" => {
                let is_inverted = self.has_mark('!');
                self.reader.read_string()?;
                if !self.name.takes(is_inverted) {
                    return Err(self.inapplicable(start, option));
                }
                self.name.add(is_inverted);
            }
            "distance" => {
                let range = read_range::<f64>(&mut self.reader, true)?;
                if is_negative(range, 0.0) {
                    let key = "argument.entity.options.distance.negative";
                    return Err(self.reader.error_at(start, key, Vec::new()));
                }
            }
            "level" => {
                let range = read_range::<i32>(&mut self.reader, true)?;
                if is_negative(range, 0) {
                    let key = "argument.entity.options.level.negative";
                    return Err(self.reader.error_at(start, key, Vec::new()));
                }
                self.selector.has_entities = false;
            }
            "x" | "y" | "z" | "dx" | "dy" | "dz" => {
                self.reader.read_number::<f64>()?;
            }
            "x_rotation" | "y_rotation" => {
                read_range::<f32>(&mut self.reader, false)?;
            }
            "limit" => {
                let limit: i32 = self.reader.read_number()?;
                if limit < 1 {
                    let key = "argument.entity.options.limit.toosmall";
                    return Err(self.reader.error_at(start, key, Vec::new()));
                }
                self.selector.is_single = limit == 1;
            }
            "sort" => {
                let order = self.reader.read_unquoted();
                self.next = Next::Order;
                if !ORDERS.contains(&order) {
                    let key = "argument.entity.options.sort.irreversible";
                    let order = vec![order.to_owned()];
                    return Err(self.reader.error_at(start, key, order));
                }
            }
            "gamemode" => self.read_game_mode(start)?,
            "team" => {
                let is_inverted = self.has_mark('!');
                self.reader.read_unquoted();
                if self.is_uniform() && !self.team.takes(is_inverted) {
                    return Err(self.inapplicable(start, option));
                }
                self.team.add(is_inverted);
            }
            "type" => self.read_type(start)?,
            "tag" => {
                self.has_mark('!');
                self.reader.read_unquoted();
            }
            "nbt" => {
                self.has_mark('!');
                snbt::read_compound(&mut self.reader)?;
            }
            "scores" => {
                self.read_map(|it| {
                    it.reader.read_unquoted();
                    it.read_assignment()?;
                    read_range::<i32>(&mut it.reader, true).map(drop)
                })?;
            }
            "advancements" => {
                let count = self.read_map(Self::read_advancement)?;
                if count > 0 {
                    self.selector.has_entities = false;
                }
            }
            _ => {
                self.has_mark('!');
                self.reader.read_id()?;
            }
        }
        self.once.push(option);
        Ok(())
    }

    /// `{…}` of what `one` reads, with commas after them, if any.
    fn read_map(&mut self, one: impl Fn(&mut Self) -> Read) -> Read<usize> {
        self.reader.expect('{')?;
        self.reader.skip_spaces();
        let mut count = 0;
        while !matches!(self.reader.peek(), None | Some('}')) {
            self.reader.skip_spaces();
            one(self)?;
            count += 1;
            self.reader.skip_spaces();
            self.reader.eat(',');
        }
        self.reader.expect('}')?;
        Ok(count)
    }

    fn read_assignment(&mut self) -> Read {
        self.reader.skip_spaces();
        self.reader.expect('=')?;
        self.reader.skip_spaces();
        Ok(())
    }

    fn read_advancement(&mut self) -> Read {
        self.reader.read_id()?;
        self.read_assignment()?;
        if self.reader.peek() != Some('{') {
            return self.reader.read_bool();
        }
        self.read_map(|it| {
            it.reader.read_unquoted();
            it.read_assignment()?;
            it.reader.read_bool()
        })?;
        Ok(())
    }

    fn read_game_mode(&mut self, start: usize) -> Read {
        self.next = Next::GameMode;
        let is_inverted = self.has_mark('!');
        if !self.game_mode.takes(is_inverted) {
            return Err(self.inapplicable(start, "gamemode"));
        }
        let mode = self.reader.read_unquoted();
        if !GAME_MODES.contains(&mode) {
            let key = "argument.entity.options.mode.invalid";
            let mode = vec![mode.to_owned()];
            return Err(self.reader.error_at(start, key, mode));
        }
        self.selector.has_entities = false;
        self.game_mode.add(is_inverted);
        Ok(())
    }

    fn read_type(&mut self, start: usize) -> Read {
        self.next = Next::Type;
        let is_inverted = self.has_mark('!');
        let is_uniform = self.is_uniform();
        if !is_uniform && !self.kind.takes(is_inverted) {
            return Err(self.inapplicable(start, "type"));
        }
        if self.has_mark('#') {
            let tag = self.reader.read_id()?;
            if is_uniform && self.kind.tags.contains(&tag) {
                return Err(self.inapplicable(start, "type"));
            }
            self.kind.tags.push(tag);
            self.kind.is_multiple |= is_uniform || is_inverted;
            return Ok(());
        }
        if !self.kind.takes(is_inverted) {
            return Err(self.inapplicable(start, "type"));
        }
        self.kind.is_multiple |= is_inverted;
        let kind = self.reader.read_id()?;
        if !self.words.has(ENTITY_TYPE, &kind) {
            let key = "argument.entity.options.type.invalid";
            return Err(self.reader.error_at(start, key, vec![kind]));
        }
        if kind == "minecraft:player" && !is_inverted {
            self.selector.has_entities = false;
        }
        self.kind.add(is_inverted);
        Ok(())
    }

    fn suggest_game_modes(&self, builder: &mut Builder<'_>) {
        let typed = builder.typed().to_lowercase();
        let (typed, inverted, plain) = match typed.strip_prefix('!') {
            Some(typed) => (typed, true, false),
            None => (typed.as_str(), typed.is_empty(), true),
        };
        for mode in GAME_MODES.iter().filter(|mode| mode.starts_with(typed)) {
            if inverted && self.game_mode.takes(true) {
                builder.offer(&format!("!{mode}"));
            }
            if plain && self.game_mode.takes(false) {
                builder.offer(mode);
            }
        }
    }

    fn suggest_types(&self, builder: &mut Builder<'_>) {
        let kinds = self.words.entries(ENTITY_TYPE).unwrap_or_default();
        let tags = self.words.tags(ENTITY_TYPE).iter().map(|tag| &tag.id);
        let is_uniform = self.is_uniform();
        let tags: Vec<&String> = tags
            .filter(|&tag| !is_uniform || !self.kind.tags.contains(tag))
            .collect();
        let has_plain = self.kind.takes(false);
        if !is_uniform || self.kind.takes(true) {
            builder.affixed_ids(kinds, "!", "");
            builder.affixed_ids(&tags, "!#", "");
        }
        if has_plain {
            builder.ids(kinds);
        }
        if if is_uniform {
            self.kind.takes(true)
        } else {
            has_plain
        } {
            builder.affixed_ids(&tags, "#", "");
        }
    }
}

fn offer_selectors(builder: &mut Builder<'_>) {
    for (selector, meaning) in SELECTORS {
        builder.offer_described(selector, meaning);
    }
}

fn is_negative<T: PartialOrd + Copy>((least, most): (Option<T>, Option<T>), zero: T) -> bool {
    [least, most].into_iter().flatten().any(|end| end < zero)
}
