//! NBT as text (`SnbtGrammar`): what is well-formed, and what could go on.

use super::grammar::{Grammar, Hint};
use super::reader::{Read, Reader, is_uuid};

/// As much of what was read as says what may be made of it.
pub(super) enum Value {
    Number,
    Bool,
    String(String),
    List,
    /// With its keys.
    Compound(Vec<String>),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Size {
    Byte,
    Short,
    Int,
    Long,
}

#[derive(Clone, Copy)]
struct Suffix {
    is_signed: Option<bool>,
    size: Option<Size>,
}

struct Integer {
    is_negative: bool,
    base: u32,
    digits: String,
    suffix: Suffix,
}

const BINARY: fn(char) -> bool = |c| matches!(c, '0' | '1' | '_');
const DECIMAL: fn(char) -> bool = |c| c.is_ascii_digit() || c == '_';
const HEX: fn(char) -> bool = |c| c.is_ascii_hexdigit() || c == '_';

/// The names of the operations a value can be made with.
pub(super) const OPERATIONS: [&str; 4] = ["true", "false", "bool", "uuid"];

fn starts_number(c: char) -> bool {
    c.is_ascii_digit() || matches!(c, '+' | '-' | '.')
}

/// `TagParser.parseAsArgument`.
pub(super) fn read_value(reader: &mut Reader<'_>) -> Read<Value> {
    let mut grammar = Grammar::new(reader.clone());
    let value = grammar.literal();
    reader.cursor = grammar.mark();
    grammar.result(value)
}

/// `TagParser.parseCompoundAsArgument`.
pub(super) fn read_compound(reader: &mut Reader<'_>) -> Read {
    match read_value(reader)? {
        Value::Compound(_) => Ok(()),
        _ => Err(reader.error("argument.nbt.expected.compound", Vec::new())),
    }
}

impl Grammar<'_> {
    pub(super) fn literal(&mut self) -> Option<Value> {
        let start = self.mark();
        if self.is_next(starts_number) {
            if self.optional(Self::float).is_some() {
                return Some(Value::Number);
            }
            if let Some(integer) = self.optional(Self::integer) {
                let size = integer.suffix.size.unwrap_or(Size::Int);
                return self.make(&integer, size).then_some(Value::Number);
            }
            self.restore(start);
        }
        // What starts like one of these can't be anything else.
        if self.is_next(|c| matches!(c, '"' | '\'')) {
            return self.quoted().map(Value::String);
        }
        if self.is_next(|c| c == '{') {
            return self.compound();
        }
        if self.is_next(|c| c == '[') {
            return self.values();
        }
        self.word_or_operation()
    }

    /// Whether it is negative.
    fn sign(&mut self) -> Option<bool> {
        let start = self.mark();
        if self.chars("+") {
            return Some(false);
        }
        self.restore(start);
        self.chars("-").then_some(true)
    }

    /// A `NumberRunParseRule`.
    fn digits(&mut self, is_digit: fn(char) -> bool, missing: &'static str) -> Option<String> {
        self.reader.skip_spaces();
        let start = self.mark();
        let digits = self.reader.read_while(is_digit).to_owned();
        let error = if digits.is_empty() {
            missing
        } else if digits.starts_with('_') || digits.ends_with('_') {
            "snbt.parser.underscore_not_allowed"
        } else {
            return Some(digits);
        };
        self.restore(start);
        self.fail_here(error, Vec::new());
        None
    }

    fn decimal(&mut self) -> Option<String> {
        self.digits(DECIMAL, "snbt.parser.expected_decimal_numeral")
    }

    fn size(&mut self) -> Option<Size> {
        let start = self.mark();
        for (letters, size) in [
            ("bB", Size::Byte),
            ("sS", Size::Short),
            ("iI", Size::Int),
            ("lL", Size::Long),
        ] {
            if self.chars(letters) {
                return Some(size);
            }
            self.restore(start);
        }
        None
    }

    fn suffix(&mut self) -> Option<Suffix> {
        let start = self.mark();
        for (letters, is_signed) in [("uU", false), ("sS", true)] {
            if self.chars(letters)
                && let Some(size) = self.size()
            {
                return Some(Suffix {
                    is_signed: Some(is_signed),
                    size: Some(size),
                });
            }
            self.restore(start);
        }
        let size = self.size()?;
        Some(Suffix {
            is_signed: None,
            size: Some(size),
        })
    }

    fn integer(&mut self) -> Option<Integer> {
        let is_negative = self.optional(Self::sign).unwrap_or(false);
        let start = self.mark();
        let (base, digits) = if self.chars("0") {
            self.after_zero()?
        } else {
            self.restore(start);
            (10, self.decimal()?)
        };
        let suffix = self.optional(Self::suffix).unwrap_or(Suffix {
            is_signed: None,
            size: None,
        });
        Some(Integer {
            is_negative,
            base,
            digits,
            suffix,
        })
    }

    fn after_zero(&mut self) -> Option<(u32, String)> {
        let start = self.mark();
        if self.chars("xX") {
            let digits = self.digits(HEX, "snbt.parser.expected_hex_numeral")?;
            return Some((16, digits));
        }
        self.restore(start);
        if self.chars("bB")
            && let Some(digits) = self.digits(BINARY, "snbt.parser.expected_binary_numeral")
        {
            return Some((2, digits));
        }
        self.restore(start);
        if self.optional(Self::decimal).is_some() {
            self.fail_here("snbt.parser.leading_zero_not_allowed", Vec::new());
            return None;
        }
        Some((10, "0".to_owned()))
    }

    /// `IntegerLiteral.create`: it fits what it is to be.
    fn make(&mut self, integer: &Integer, size: Size) -> bool {
        let is_signed = integer.suffix.is_signed.unwrap_or(integer.base == 10);
        if !is_signed && integer.is_negative {
            self.fail_here("snbt.parser.expected_non_negative_number", Vec::new());
            return false;
        }
        let digits = integer.digits.replace('_', "");
        let sign = if integer.is_negative { "-" } else { "" };
        let bits = match size {
            Size::Byte => 8,
            Size::Short => 16,
            Size::Int => 32,
            Size::Long => 64,
        };
        let value = i128::from_str_radix(&format!("{sign}{digits}"), integer.base).ok();
        let (least, most) = if is_signed {
            (-(1_i128 << (bits - 1)), (1 << (bits - 1)) - 1)
        } else {
            (0, (1 << bits) - 1)
        };
        let fits = value.is_some_and(|value| (least..=most).contains(&value));
        if !fits {
            self.fail_here("snbt.parser.number_parse_failure", vec![digits]);
        }
        fits
    }

    fn exponent(&mut self) -> Option<String> {
        let is_there = self.chars("eE");
        if !is_there {
            return None;
        }
        let sign = self.optional(Self::sign).unwrap_or(false);
        let digits = self.decimal()?;
        Some(format!("e{}{digits}", if sign { "-" } else { "" }))
    }

    /// Whether it is a float.
    fn float_suffix(&mut self) -> Option<bool> {
        let start = self.mark();
        if self.chars("fF") {
            return Some(true);
        }
        self.restore(start);
        self.chars("dD").then_some(false)
    }

    fn float(&mut self) -> Option<()> {
        self.optional(Self::sign);
        let (number, is_float) = self.float_parts()?;
        let number = number.replace('_', "");
        let is_finite = if is_float {
            number.parse().is_ok_and(f32::is_finite)
        } else {
            number.parse().is_ok_and(f64::is_finite)
        };
        if !is_finite {
            self.fail_here("snbt.parser.infinity_not_allowed", Vec::new());
        }
        is_finite.then_some(())
    }

    fn float_parts(&mut self) -> Option<(String, bool)> {
        let start = self.mark();
        if let Some(whole) = self.decimal()
            && self.chars(".")
        {
            let fraction = self.optional(Self::decimal).unwrap_or_default();
            let exponent = self.optional(Self::exponent).unwrap_or_default();
            let is_float = self.optional(Self::float_suffix).unwrap_or(false);
            return Some((format!("{whole}.{fraction}{exponent}"), is_float));
        }
        self.restore(start);
        if self.chars(".") {
            let fraction = self.decimal()?;
            let exponent = self.optional(Self::exponent).unwrap_or_default();
            let is_float = self.optional(Self::float_suffix).unwrap_or(false);
            return Some((format!(".{fraction}{exponent}"), is_float));
        }
        self.restore(start);
        if let Some(whole) = self.decimal()
            && let Some(exponent) = self.exponent()
        {
            let is_float = self.optional(Self::float_suffix).unwrap_or(false);
            return Some((format!("{whole}{exponent}"), is_float));
        }
        self.restore(start);
        let whole = self.decimal()?;
        let exponent = self.optional(Self::exponent).unwrap_or_default();
        let is_float = self.float_suffix()?;
        Some((format!("{whole}{exponent}"), is_float))
    }

    fn quoted(&mut self) -> Option<String> {
        let start = self.mark();
        if self.chars("\"") {
            let text = self.contents("'");
            return self.chars("\"").then_some(text);
        }
        self.restore(start);
        if !self.chars("'") {
            return None;
        }
        let text = self.contents("\"");
        self.chars("'").then_some(text)
    }

    /// What is between quotes, `other` being the ones that don't end it.
    fn contents(&mut self, other: &'static str) -> String {
        let mut text = String::new();
        while let Some(chunk) = self.optional(|it| it.chunk(other)) {
            text += &chunk;
        }
        text
    }

    fn chunk(&mut self, other: &'static str) -> Option<String> {
        let start = self.mark();
        let plain = self
            .reader
            .read_while(|c| !matches!(c, '"' | '\'' | '\\'))
            .to_owned();
        if !plain.is_empty() {
            return Some(plain);
        }
        self.fail_here("snbt.parser.invalid_string_contents", Vec::new());
        if self.chars("\\")
            && let Some(escaped) = self.escaped()
        {
            return Some(escaped);
        }
        self.restore(start);
        self.chars(other).then(|| other.to_owned())
    }

    fn escaped(&mut self) -> Option<String> {
        const PLAIN: [(&str, char); 9] = [
            ("b", '\u{8}'),
            ("s", ' '),
            ("t", '\t'),
            ("n", '\n'),
            ("f", '\u{c}'),
            ("r", '\r'),
            ("\\", '\\'),
            ("'", '\''),
            ("\"", '"'),
        ];
        let start = self.mark();
        for (letter, meant) in PLAIN {
            if self.chars(letter) {
                return Some(meant.to_string());
            }
            self.restore(start);
        }
        for (letter, length) in [("x", 2), ("u", 4), ("U", 8)] {
            if self.chars(letter)
                && let Some(code) = self.hex(length)
            {
                // Java's strings can have half a pair, which ours can't.
                return if code <= 0x10ffff {
                    Some(char::from_u32(code).unwrap_or('\u{fffd}').to_string())
                } else {
                    let shown = vec![format!("U+{code:08X}")];
                    self.fail_here("snbt.parser.invalid_codepoint", shown);
                    None
                };
            }
            self.restore(start);
        }
        // Which names there are isn't known here.
        let is_named = self.chars("N") && self.chars("{") && {
            let name = self
                .reader
                .read_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | ' '));
            if name.is_empty() {
                self.fail_here("snbt.parser.invalid_character_name", Vec::new());
            }
            !name.is_empty()
        };
        (is_named && self.chars("}")).then(|| "\u{fffd}".to_owned())
    }

    fn hex(&mut self, length: usize) -> Option<u32> {
        let start = self.mark();
        let digits: String = self
            .reader
            .rest()
            .chars()
            .take(length)
            .take_while(char::is_ascii_hexdigit)
            .collect();
        if digits.len() < length {
            self.restore(start);
            self.fail_here("snbt.parser.expected_hex_escape", vec![length.to_string()]);
            return None;
        }
        self.reader.cursor += length;
        u32::from_str_radix(&digits, 16).ok()
    }

    fn unquoted(&mut self) -> Option<String> {
        self.reader.skip_spaces();
        let word = self.reader.read_unquoted().to_owned();
        if word.is_empty() {
            self.fail_here("snbt.parser.expected_unquoted_string", Vec::new());
            return None;
        }
        Some(word)
    }

    fn word_or_operation(&mut self) -> Option<Value> {
        let word = self.unquoted()?;
        let given = self.optional(|it| {
            let is_open = it.chars("(");
            let given = is_open.then(|| it.list(Self::literal))?;
            it.chars(")").then_some(given)
        });
        if word.starts_with(starts_number) {
            let error = self
                .reader
                .error("snbt.parser.invalid_unquoted_start", Vec::new());
            self.fail(self.mark(), Hint::Operation, error);
            return None;
        }
        let Some(given) = given else {
            let is_bool = word.eq_ignore_ascii_case("true") || word.eq_ignore_ascii_case("false");
            return Some(if is_bool {
                Value::Bool
            } else {
                Value::String(word)
            });
        };
        let error = match (word.as_str(), given.as_slice()) {
            ("bool", [Value::Number | Value::Bool]) => return Some(Value::Bool),
            ("bool", [_]) => "snbt.parser.expected_number_or_boolean",
            ("uuid", [Value::String(text)]) if is_uuid(text) => return Some(Value::List),
            ("uuid", [_]) => "snbt.parser.expected_string_uuid",
            _ => {
                let shown = vec![format!("{word}/{}", given.len())];
                self.fail_here("snbt.parser.no_such_operation", shown);
                return None;
            }
        };
        self.fail_here(error, Vec::new());
        None
    }

    fn compound(&mut self) -> Option<Value> {
        if !self.chars("{") {
            return None;
        }
        let keys = self.list(Self::entry);
        self.chars("}").then_some(Value::Compound(keys))
    }

    /// The key of one.
    fn entry(&mut self) -> Option<String> {
        let key = match self.optional(Self::quoted) {
            Some(key) => key,
            None => self.unquoted()?,
        };
        if !self.chars(":") {
            return None;
        }
        self.literal()?;
        if key.is_empty() {
            self.fail_here("snbt.parser.empty_key", Vec::new());
            return None;
        }
        Some(key)
    }

    /// A list, or an array of numbers of one kind.
    fn values(&mut self) -> Option<Value> {
        if !self.chars("[") {
            return None;
        }
        let array = self.optional(|it| {
            let size = it.array_kind()?;
            let is_array = it.chars(";");
            is_array.then(|| (size, it.list(Self::integer)))
        });
        if array.is_none() {
            self.list(Self::literal);
        }
        if !self.chars("]") {
            return None;
        }
        let (own, numbers) = array.unwrap_or((Size::Int, Vec::new()));
        for number in &numbers {
            let size = number.suffix.size.unwrap_or(own);
            // A bigger one doesn't fit, nor does another in one of bytes.
            if size > own {
                self.fail_here("snbt.parser.invalid_array_element_type", Vec::new());
                return None;
            }
            if !self.make(number, size) {
                return None;
            }
        }
        Some(Value::List)
    }

    fn array_kind(&mut self) -> Option<Size> {
        let start = self.mark();
        for (letter, size) in [("B", Size::Byte), ("L", Size::Long), ("I", Size::Int)] {
            if self.chars(letter) {
                return Some(size);
            }
            self.restore(start);
        }
        None
    }
}
