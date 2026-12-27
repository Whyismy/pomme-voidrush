//! What vanilla's packrat grammars share: a reader that remembers how far a
//! try got before it failed, and what could have gone on from there.

use super::reader::{Read, Reader, SyntaxError};

/// What could have been read where a grammar failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hint {
    Nothing,
    /// One of these characters.
    Chars(&'static str),
    /// An operation of SNBT.
    Operation,
    Item,
    ItemTag,
    Component,
    Predicate,
}

pub(super) struct Grammar<'a> {
    pub(super) reader: Reader<'a>,
    /// The furthest place something failed at, or was read up to.
    furthest: Option<usize>,
    failures: Vec<(Hint, SyntaxError)>,
}

impl<'a> Grammar<'a> {
    pub(super) fn new(reader: Reader<'a>) -> Self {
        Self {
            reader,
            furthest: None,
            failures: Vec::new(),
        }
    }

    pub(super) fn mark(&self) -> usize {
        self.reader.cursor
    }

    pub(super) fn restore(&mut self, mark: usize) {
        self.reader.cursor = mark;
    }

    /// Failures before `at` don't count any more.
    pub(super) fn finish(&mut self, at: usize) {
        if self.furthest.is_none_or(|furthest| at > furthest) {
            self.furthest = Some(at);
            self.failures.clear();
        }
    }

    pub(super) fn fail(&mut self, at: usize, hint: Hint, error: SyntaxError) {
        self.finish(at);
        if self.furthest == Some(at) {
            self.failures.push((hint, error));
        }
    }

    /// Fails where the reader is.
    pub(super) fn fail_here(&mut self, key: &'static str, args: Vec<String>) {
        let error = self.reader.error(key, args);
        self.fail(self.mark(), Hint::Nothing, error);
    }

    /// The next character past the spaces, if it is one of `any`.
    pub(super) fn chars(&mut self, any: &'static str) -> bool {
        self.reader.skip_spaces();
        let mark = self.mark();
        let next = self.reader.peek();
        if let Some(c) = next {
            self.reader.cursor += c.len_utf8();
        }
        let is_one = next.is_some_and(|c| any.contains(c));
        if !is_one {
            let wanted: Vec<String> = any.chars().map(String::from).collect();
            let args = vec![wanted.join("|")];
            let error = SyntaxError {
                key: "argument.literal.incorrect",
                args,
                cursor: Some(mark),
            };
            self.fail(mark, Hint::Chars(any), error);
        }
        is_one
    }

    /// Whether the next character past the spaces is one `is_one` takes.
    pub(super) fn is_next(&mut self, is_one: impl Fn(char) -> bool) -> bool {
        let mark = self.mark();
        self.reader.skip_spaces();
        let next = self.reader.peek();
        self.restore(mark);
        next.is_some_and(is_one)
    }

    /// Does `rule`, or nothing where it fails.
    pub(super) fn optional<T>(&mut self, rule: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        let mark = self.mark();
        let read = rule(self);
        if read.is_none() {
            self.restore(mark);
        }
        read
    }

    /// `rule` over and over with commas between, and one at the end if it
    /// likes (`Term.repeatedWithTrailingSeparator`).
    pub(super) fn list<T>(&mut self, rule: impl Fn(&mut Self) -> Option<T>) -> Vec<T> {
        let mut read = Vec::new();
        loop {
            if !read.is_empty() {
                let mark = self.mark();
                if !self.chars(",") {
                    self.restore(mark);
                    return read;
                }
            }
            match self.optional(&rule) {
                Some(one) => read.push(one),
                None => return read,
            }
        }
    }

    /// `Grammar.parseForCommands`: what the whole grammar gave, else the
    /// first thing that failed the furthest in.
    pub(super) fn result<T>(self, read: Option<T>) -> Read<T> {
        read.ok_or_else(|| {
            let first = self.failures.into_iter().next();
            first.map_or_else(
                || SyntaxError::at("command.unknown.argument", self.reader.cursor),
                |(_, error)| error,
            )
        })
    }

    /// Where the grammar got, having read all it is for if `is_read`, and
    /// what could follow.
    pub(super) fn hints(mut self, is_read: bool) -> (usize, Vec<Hint>) {
        if is_read {
            self.finish(self.mark());
        }
        let at = self.furthest.unwrap_or(self.reader.cursor);
        (
            at,
            self.failures.into_iter().map(|(hint, _)| hint).collect(),
        )
    }
}
