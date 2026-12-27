//! Brigadier's `StringReader`, over byte offsets into the text, and what its
//! argument types share.

use std::str::FromStr;

/// A Brigadier `CommandSyntaxException`: its message's translation key and
/// arguments, and the reader position `createWithContext` captured (`None`
/// for a context-free `create()`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxError {
    pub key: &'static str,
    pub args: Vec<String>,
    pub cursor: Option<usize>,
}

impl SyntaxError {
    pub(super) fn at(key: &'static str, cursor: usize) -> Self {
        Self {
            key,
            args: Vec::new(),
            cursor: Some(cursor),
        }
    }

    /// One without a place in the text.
    pub(super) fn anywhere(key: &'static str, args: Vec<String>) -> Self {
        Self {
            key,
            args,
            cursor: None,
        }
    }
}

pub(super) type Read<T = ()> = Result<T, SyntaxError>;

#[derive(Clone)]
pub(super) struct Reader<'a> {
    pub(super) input: &'a str,
    pub(super) cursor: usize,
}

impl<'a> Reader<'a> {
    pub(super) fn new(input: &'a str, cursor: usize) -> Self {
        Self { input, cursor }
    }

    pub(super) fn can_read(&self) -> bool {
        self.cursor < self.input.len()
    }

    pub(super) fn rest(&self) -> &'a str {
        &self.input[self.cursor..]
    }

    pub(super) fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    pub(super) fn eat(&mut self, c: char) -> bool {
        let matched = self.peek() == Some(c);
        if matched {
            self.cursor += c.len_utf8();
        }
        matched
    }

    pub(super) fn at_separator(&self) -> bool {
        matches!(self.peek(), None | Some(' '))
    }

    /// `createWithContext(reader)`.
    pub(super) fn error(&self, key: &'static str, args: Vec<String>) -> SyntaxError {
        SyntaxError {
            key,
            args,
            cursor: Some(self.cursor),
        }
    }

    /// `setCursor(start)`, then `createWithContext(reader)`.
    pub(super) fn error_at(
        &mut self,
        start: usize,
        key: &'static str,
        args: Vec<String>,
    ) -> SyntaxError {
        self.cursor = start;
        self.error(key, args)
    }

    pub(super) fn expect(&mut self, c: char) -> Read {
        if self.eat(c) {
            Ok(())
        } else {
            Err(self.error("parsing.expected", vec![c.to_string()]))
        }
    }

    pub(super) fn read_while(&mut self, allowed: impl Fn(char) -> bool) -> &'a str {
        let start = self.cursor;
        while let Some(c) = self.peek().filter(|&c| allowed(c)) {
            self.cursor += c.len_utf8();
        }
        &self.input[start..self.cursor]
    }

    /// `skipWhitespace`.
    pub(super) fn skip_spaces(&mut self) {
        self.read_while(is_java_space);
    }

    /// `readInt`/`readLong`/`readFloat`/`readDouble`.
    pub(super) fn read_number<T: JavaNumber>(&mut self) -> Read<T> {
        let start = self.cursor;
        let number = self.read_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-'));
        if number.is_empty() {
            return Err(self.error(T::EXPECTED, Vec::new()));
        }
        number
            .parse()
            .map_err(|_| self.error_at(start, T::INVALID, vec![number.to_owned()]))
    }

    pub(super) fn read_unquoted(&mut self) -> &'a str {
        self.read_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+'))
    }

    pub(super) fn read_string(&mut self) -> Read<String> {
        let Some(quote @ ('"' | '\'')) = self.peek() else {
            return Ok(self.read_unquoted().to_owned());
        };
        self.cursor += 1;
        let mut out = String::new();
        let mut escaped = false;
        while let Some(c) = self.peek() {
            self.cursor += c.len_utf8();
            if escaped {
                if c != quote && c != '\\' {
                    self.cursor -= c.len_utf8();
                    return Err(self.error("parsing.quote.escape", vec![c.to_string()]));
                }
                out.push(c);
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == quote {
                return Ok(out);
            } else {
                out.push(c);
            }
        }
        Err(self.error("parsing.quote.expected.end", Vec::new()))
    }

    /// `readBoolean`.
    pub(super) fn read_bool(&mut self) -> Read {
        let start = self.cursor;
        let value = self.read_string()?;
        if value.is_empty() {
            return Err(self.error("parsing.bool.expected", Vec::new()));
        }
        if value != "true" && value != "false" {
            return Err(self.error_at(start, "parsing.bool.invalid", vec![value]));
        }
        Ok(())
    }

    /// `Identifier.read`: the whole id it names.
    pub(super) fn read_id(&mut self) -> Read<String> {
        let start = self.cursor;
        let raw =
            self.read_while(|c| matches!(c, '0'..='9' | 'a'..='z' | '_' | ':' | '/' | '.' | '-'));
        let (namespace, path) = raw.split_once(':').unwrap_or(("", raw));
        if namespace == ".." || namespace.contains('/') || path.contains(':') {
            return Err(self.error_at(start, "argument.id.invalid", Vec::new()));
        }
        Ok(match namespace {
            "" => format!("minecraft:{path}"),
            _ => raw.to_owned(),
        })
    }
}

/// `Character.isWhitespace`.
fn is_java_space(c: char) -> bool {
    match c {
        '\u{1c}'..='\u{1f}' => true,
        '\u{85}' | '\u{a0}' | '\u{2007}' | '\u{202f}' => false,
        _ => c.is_whitespace(),
    }
}

/// How long Java has it.
pub(super) fn java_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `UUID.fromString` takes it.
pub(super) fn is_uuid(text: &str) -> bool {
    java_len(text) <= 36
        && text.split('-').count() == 5
        && text
            .split('-')
            .all(|part| i64::from_str_radix(part, 16).is_ok())
}

/// A Brigadier number type: its reader and range-check messages, extremes,
/// and Java `toString`.
pub(super) trait JavaNumber: FromStr + PartialOrd + Copy {
    const EXPECTED: &'static str;
    const INVALID: &'static str;
    const LOW: &'static str;
    const BIG: &'static str;
    const LOWEST: Self;
    const HIGHEST: Self;
    fn java_string(self) -> String;
}

macro_rules! java_number {
    ($ty:ty, $reader:literal, $argument:literal, $to_string:expr) => {
        impl JavaNumber for $ty {
            const EXPECTED: &'static str = concat!("parsing.", $reader, ".expected");
            const INVALID: &'static str = concat!("parsing.", $reader, ".invalid");
            const LOW: &'static str = concat!("argument.", $argument, ".low");
            const BIG: &'static str = concat!("argument.", $argument, ".big");
            const LOWEST: Self = <$ty>::MIN;
            const HIGHEST: Self = <$ty>::MAX;
            fn java_string(self) -> String {
                ($to_string)(self)
            }
        }
    };
}

java_number!(i32, "int", "integer", |v: i32| v.to_string());
java_number!(i64, "long", "long", |v: i64| v.to_string());
java_number!(f32, "float", "float", |v: f32| java_float_string(&format!(
    "{v:e}"
)));
java_number!(f64, "double", "double", |v: f64| java_float_string(
    &format!("{v:e}")
));

/// Java's `Float.toString`/`Double.toString` from Rust's shortest `{:e}`
/// form: plain digits from 10^-3 up to 10^7, else `d.dddE<n>`.
pub(super) fn java_float_string(sci: &str) -> String {
    let (sign, sci) = match sci.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", sci),
    };
    let Some((mantissa, exponent)) = sci.split_once('e') else {
        return format!("{sign}{}", if sci == "inf" { "Infinity" } else { sci });
    };
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let digits = mantissa.replace('.', "");
    let or_zero = |s: &str| {
        if s.is_empty() {
            "0".to_owned()
        } else {
            s.to_owned()
        }
    };
    let body = if digits == "0" {
        "0.0".to_owned()
    } else if !(-3..7).contains(&exponent) {
        let (first, rest) = digits.split_at(1);
        format!("{first}.{}E{exponent}", or_zero(rest))
    } else if exponent < 0 {
        format!("0.{}{digits}", "0".repeat((-exponent - 1) as usize))
    } else {
        let point = exponent as usize + 1;
        let padded = format!("{digits:0<point$}");
        let (int, frac) = padded.split_at(point);
        format!("{int}.{}", or_zero(frac))
    };
    format!("{sign}{body}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_float_strings() {
        let f = |v: f64| java_float_string(&format!("{v:e}"));
        assert_eq!(f(1234.5), "1234.5");
        assert_eq!(f(1.0), "1.0");
        assert_eq!(f(100.0), "100.0");
        assert_eq!(f(0.001), "0.001");
        assert_eq!(f(0.0001), "1.0E-4");
        assert_eq!(f(1e7), "1.0E7");
        assert_eq!(f(-0.0), "-0.0");
        assert_eq!(f32::MIN.java_string(), "-3.4028235E38");
        assert_eq!(f64::INFINITY.java_string(), "Infinity");
    }
}
