//! Word text objects (iw, aw, iW, aW).
//!
//! A port of Vim's `current_word()` (textobject.c) with the word steps it
//! uses. A position is a byte offset. That of a line break, or of the end of
//! the text, is the NUL that ends the line in Vim, and counts as white space.

use super::helpers::{class_at, next_char_boundary, prev_char_boundary, CharClass};
use super::types::{TextObjectContext, TextObjectRange};
use crate::commands::helpers::{line_end_for_offset, line_start_for_offset};
use crate::grammar::types::TextObjectScope;
use crate::primitives::{WordCharSet, WordKind};

/// Compute a word text object for an operator.
///
/// `scope` picks `iw` or `aw`, `kind` picks `iw` or `iW`. On an empty line
/// `iw` is an empty range. `None` for an empty text, and where Vim fails:
/// `aw` with no word after the white space at the end of the text.
#[must_use]
pub fn compute_word_object(
    ctx: &TextObjectContext<'_>,
    scope: TextObjectScope,
    kind: WordKind,
) -> Option<TextObjectRange> {
    if ctx.text.is_empty() {
        return None;
    }
    word_object_for_operator(ctx, scope, kind, 1, None).ok()
}

/// `v` or `V` between the operator and the object.
#[derive(Clone, Copy)]
pub(crate) struct Force {
    /// `V`.
    pub(crate) linewise: bool,
    /// `v` on a single character leaves an empty range.
    pub(crate) keeps_empty: bool,
}

/// The range of `count` word objects for an operator, or the cursor where
/// Vim leaves it when there are not that many.
pub(crate) fn word_object_for_operator(
    ctx: &TextObjectContext<'_>,
    scope: TextObjectScope,
    kind: WordKind,
    count: u32,
    force: Option<Force>,
) -> Result<TextObjectRange, usize> {
    let cursor = ctx.cursor.get().min(ctx.text.len());
    let mut at = Walker::new(ctx, kind, cursor, false);
    // Outside Visual the cursor is never on the NUL of a line with text.
    at.leave_nul();
    let cursor = at.pos;
    let area = at.current_word(cursor, None, count, scope);
    if !area.found {
        at.leave_nul();
        return Err(at.pos);
    }
    let text = at.text;
    let start = area.start;
    // ops.c `do_pending_operator()`: `v` toggles `inclusive`.
    let inclusive = match force {
        Some(force) if force.linewise => {
            let end = line_end_for_offset(ctx.text, at.pos) + 1;
            return Ok(TextObjectRange::line(
                line_start_for_offset(text, start),
                end.min(ctx.text.len()),
            ));
        }
        Some(force) => !area.inclusive || (at.pos == start && !force.keeps_empty),
        None => area.inclusive,
    };
    if !inclusive && at.pos > start && at.at_line_start() {
        // ops.c `do_pending_operator()`: an exclusive end in column 0 goes
        // back over the line break, and takes whole lines from an indent.
        let line_break = at.pos - 1;
        return Ok(if in_indent(text, start) {
            TextObjectRange::line(line_start_for_offset(text, start), at.pos)
        } else {
            TextObjectRange::char(start, line_break)
        });
    }
    let end = if at.on_nul() || !inclusive {
        at.pos
    } else {
        next_char_boundary(text, at.pos)
    };
    Ok(TextObjectRange::char(start, end))
}

/// The whole lines a delete takes for `object` when it spans lines and
/// leaves only white space of them (ops.c `op_delete()`).
pub(crate) fn delete_leaves_blank_line(
    text: &str,
    object: &TextObjectRange,
) -> Option<TextObjectRange> {
    let (start, end) = (object.start(), object.end());
    let line_end = line_end_for_offset(text, end);
    let blank = |s: &str| s.bytes().all(|b| matches!(b, b' ' | b'\t'));
    (!object.linewise
        && text[start..end].contains('\n')
        && in_indent(text, start)
        && blank(&text[end..line_end]))
    .then(|| {
        TextObjectRange::line(
            line_start_for_offset(text, start),
            (line_end + 1).min(text.len()),
        )
    })
}

/// Whether only white space is before `pos` in its line (indent.c
/// `inindent()`).
fn in_indent(text: &str, pos: usize) -> bool {
    text[line_start_for_offset(text, pos)..pos]
        .bytes()
        .all(|b| matches!(b, b' ' | b'\t'))
}

/// A Visual selection after a word object: its ends, each on a character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WordSelection {
    pub(crate) anchor: usize,
    pub(crate) head: usize,
}

/// Select or extend by `count` word objects in Visual. When there are not
/// that many the head stays where Vim leaves the cursor. `exclusive` is
/// `'selection'` set to that.
pub(crate) fn word_object_for_visual(
    ctx: &TextObjectContext<'_>,
    scope: TextObjectScope,
    kind: WordKind,
    count: u32,
    anchor: usize,
    exclusive: bool,
) -> WordSelection {
    let head = ctx.cursor.get().min(ctx.text.len());
    let anchor = anchor.min(ctx.text.len());
    let mut at = Walker::new(ctx, kind, head, true);
    if exclusive && anchor < head {
        at.dec();
    }
    let from = at.pos;
    let area = at.current_word(from, Some(anchor), count, scope);
    if !area.found {
        at.leave_nul();
    } else if exclusive && area.inclusive && area.start <= at.pos {
        at.inc();
    }
    WordSelection {
        anchor: area.start,
        head: at.pos,
    }
}

/// What `current_word()` found. Its end is the position of the walker.
struct Area {
    /// `oap->start`, or `VIsual`.
    start: usize,
    /// `oap->inclusive`.
    inclusive: bool,
    /// False when it returns FAIL.
    found: bool,
}

/// Where `inc()` and `dec()` of misc2.c went.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    /// 0: to a character of the line.
    Char,
    /// 2: to the NUL of the line.
    Nul,
    /// 1: to another line.
    Line,
    /// -1: nowhere, at an end of the text.
    Stuck,
}

/// `curwin->w_cursor`, and `cls()` for one kind of word.
struct Walker<'a> {
    text: &'a str,
    pos: usize,
    kind: WordKind,
    word_chars: &'a WordCharSet,
}

impl<'a> Walker<'a> {
    /// A final line break ends the last line. For an operator the empty line
    /// after it is one only with the cursor there, and in a text that is
    /// nothing else. A Visual selection can go there (`visual`), as with `w`.
    fn new(ctx: &TextObjectContext<'a>, kind: WordKind, pos: usize, visual: bool) -> Self {
        let text = match ctx.text.strip_suffix('\n') {
            Some(lines) if !visual && pos < ctx.text.len() && !lines.is_empty() => lines,
            _ => ctx.text,
        };
        Self {
            text,
            pos,
            kind,
            word_chars: ctx.word_chars,
        }
    }

    fn on_nul(&self) -> bool {
        matches!(self.text.as_bytes().get(self.pos), None | Some(b'\n'))
    }

    fn at_line_start(&self) -> bool {
        self.pos == 0 || self.text.as_bytes().get(self.pos - 1) == Some(&b'\n')
    }

    fn on_empty_line(&self) -> bool {
        self.at_line_start() && self.on_nul()
    }

    fn on_last_line(&self) -> bool {
        !self.text[self.pos..].contains('\n')
    }

    fn class(&self) -> CharClass {
        class_at(self.text, self.pos, self.kind, self.word_chars).unwrap_or(CharClass::Whitespace)
    }

    fn on_white(&self) -> bool {
        self.class().is_whitespace()
    }

    fn inc(&mut self) -> Step {
        if !self.on_nul() {
            self.pos = next_char_boundary(self.text, self.pos);
            return if self.on_nul() { Step::Nul } else { Step::Char };
        }
        if self.pos == self.text.len() {
            return Step::Stuck;
        }
        self.pos += 1;
        Step::Line
    }

    fn dec(&mut self) -> Step {
        if !self.at_line_start() {
            self.pos = prev_char_boundary(self.text, self.pos);
            return Step::Char;
        }
        if self.pos == 0 {
            return Step::Stuck;
        }
        self.pos -= 1;
        Step::Line
    }

    /// `incl()`: `inc()` that does not stop on the NUL of a line with text.
    fn incl(&mut self) -> Step {
        match self.inc() {
            Step::Nul => self.inc(),
            step => step,
        }
    }

    /// `decl()`: the same for `dec()`.
    fn decl(&mut self) -> Step {
        match self.dec() {
            Step::Line if !self.at_line_start() => self.dec(),
            step => step,
        }
    }

    fn one_left(&mut self) -> bool {
        !self.at_line_start() && self.dec() == Step::Char
    }

    /// To the last character of the line from its NUL.
    fn leave_nul(&mut self) {
        if self.on_nul() {
            self.one_left();
        }
    }

    /// `skip_chars()`: true at an end of the text.
    fn skip(&mut self, class: CharClass, step: fn(&mut Self) -> Step) -> bool {
        while self.class() == class {
            if step(self) == Step::Stuck {
                return true;
            }
        }
        false
    }

    fn back_in_line(&mut self) {
        let class = self.class();
        while !self.at_line_start() {
            self.dec();
            if self.class() != class {
                self.inc();
                break;
            }
        }
    }

    /// `fwd_word()` for one word, with `eol`. False for FAIL.
    fn fwd_word(&mut self) -> bool {
        let class = self.class();
        let last_line = self.on_last_line();
        match self.inc() {
            Step::Stuck => return false,
            Step::Nul | Step::Line => return !last_line,
            Step::Char => {}
        }
        if !class.is_whitespace() {
            while self.class() == class {
                if self.inc() != Step::Char {
                    return true;
                }
            }
        }
        while self.on_white() && !self.on_empty_line() {
            if self.inc() != Step::Char {
                return true;
            }
        }
        true
    }

    /// `end_word()` for one word, with `stop` and `empty`.
    fn end_word(&mut self) -> bool {
        let class = self.class();
        if self.inc() == Step::Stuck {
            return false;
        }
        if class.is_whitespace() {
            while self.on_white() {
                if self.on_empty_line() {
                    return true;
                }
                if self.inc() == Step::Stuck {
                    return false;
                }
            }
            if self.skip(self.class(), Self::inc) {
                return false;
            }
        } else if self.class() == class && self.skip(class, Self::inc) {
            return false;
        }
        self.dec();
        true
    }

    /// `bck_word()` for one word, with `stop`.
    fn bck_word(&mut self) -> bool {
        let class = self.class();
        if self.dec() == Step::Stuck {
            return false;
        }
        if class.is_whitespace() || self.class() == class {
            while self.on_white() {
                if self.on_empty_line() || self.dec() == Step::Stuck {
                    return true;
                }
            }
            if self.skip(self.class(), Self::dec) {
                return true;
            }
        }
        self.inc();
        true
    }

    /// `bckend_word()` for one word, with `eol`.
    fn bckend_word(&mut self) -> bool {
        let class = self.class();
        match self.dec() {
            Step::Stuck => return false,
            Step::Line => return true,
            _ => {}
        }
        if !class.is_whitespace() {
            while self.class() == class {
                if self.dec() != Step::Char {
                    return true;
                }
            }
        }
        while self.on_white() && !self.on_empty_line() {
            if self.dec() != Step::Char {
                return true;
            }
        }
        true
    }

    /// `current_word()`. `visual` is `VIsual`, `None` for an operator.
    fn current_word(
        &mut self,
        cursor: usize,
        visual: Option<usize>,
        count: u32,
        scope: TextObjectScope,
    ) -> Area {
        let include = !scope.is_inner();
        let mut count = count.max(1);
        let mut area = Area {
            start: visual.unwrap_or(cursor),
            inclusive: true,
            found: false,
        };
        let mut include_white = false;

        if visual.is_none_or(|anchor| anchor == cursor) {
            self.back_in_line();
            let start = self.pos;
            if self.on_white() == include {
                if !self.end_word() {
                    return area;
                }
            } else {
                self.fwd_word();
                if !self.at_line_start() {
                    self.one_left();
                } else if self.pos != start {
                    // Vim goes back from an empty last line too, to the line
                    // above it, and `diw` there joins the two.
                    self.decl();
                }
                include_white = include;
            }
            area.start = start;
            count -= 1;
        }

        while count > 0 {
            area.inclusive = true;
            if visual.is_some() && self.pos < area.start {
                if self.decl() == Step::Stuck {
                    return area;
                }
                if include == self.on_white() {
                    if !self.bck_word() {
                        return area;
                    }
                } else {
                    if !self.bckend_word() {
                        return area;
                    }
                    self.incl();
                }
            } else {
                if self.incl() == Step::Stuck {
                    return area;
                }
                if include == self.on_white() {
                    if !self.end_word() {
                        return area;
                    }
                } else {
                    if !self.fwd_word() && count > 1 {
                        return area;
                    }
                    area.inclusive = self.one_left();
                }
            }
            count -= 1;
        }

        if include_white && (!self.on_white() || (self.at_line_start() && !area.inclusive)) {
            // No white space after the word: take that before it, but not the
            // indent.
            let end = self.pos;
            self.pos = area.start;
            if self.one_left() {
                self.back_in_line();
                if self.on_white() && !self.at_line_start() {
                    area.start = self.pos;
                }
            }
            self.pos = end;
        }
        area.found = true;
        area
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Helper to run tests
    fn check(
        text: &str,
        cursor: usize,
        inner: bool,
        kind: WordKind,
        expected: Option<(usize, usize)>,
    ) {
        let ctx = TextObjectContext::new(text, cursor);
        let result = compute_word_object(&ctx, TextObjectScope::from_inner_flag(inner), kind);
        match (result, expected) {
            (Some(r), Some((s, e))) => {
                assert_eq!(r.start(), s, "start mismatch for '{}' at {}", text, cursor);
                assert_eq!(r.end(), e, "end mismatch for '{}' at {}", text, cursor);
            }
            (None, None) => {}
            _ => panic!("result {:?} != expected {:?}", result, expected),
        }
    }

    // ─────────────────────────────────────────────────────────────────────────
    // INNER WORD (iw)
    // ─────────────────────────────────────────────────────────────────────────

    #[test]
    fn test_iw_single_word() {
        check("hello", 0, true, WordKind::Word, Some((0, 5)));
        check("hello", 2, true, WordKind::Word, Some((0, 5)));
        check("hello", 4, true, WordKind::Word, Some((0, 5)));
    }

    #[test]
    fn test_iw_two_words() {
        check("hello world", 0, true, WordKind::Word, Some((0, 5)));
        check("hello world", 6, true, WordKind::Word, Some((6, 11)));
    }

    #[test]
    fn test_iw_cursor_on_space() {
        check("hello world", 5, true, WordKind::Word, Some((5, 6)));
    }

    #[test]
    fn test_iw_with_punctuation() {
        check("hello, world", 5, true, WordKind::Word, Some((5, 6))); // comma
        check("hello, world", 7, true, WordKind::Word, Some((7, 12))); // world
    }

    #[test]
    fn test_iw_all_punctuation() {
        check("...", 1, true, WordKind::Word, Some((0, 3)));
    }

    // ─────────────────────────────────────────────────────────────────────────
    // AROUND WORD (aw)
    // ─────────────────────────────────────────────────────────────────────────

    #[test]
    fn test_aw_includes_trailing_space() {
        check("hello world", 0, false, WordKind::Word, Some((0, 6))); // "hello "
    }

    #[test]
    fn test_aw_last_word_includes_leading_space() {
        check("hello world", 6, false, WordKind::Word, Some((5, 11))); // " world"
    }

    #[test]
    fn test_aw_cursor_on_space() {
        check("hello world", 5, false, WordKind::Word, Some((5, 11))); // " world"
    }

    // ─────────────────────────────────────────────────────────────────────────
    // INNER WORD (iW) - BIG WORD
    // ─────────────────────────────────────────────────────────────────────────

    #[test]
    fn test_iW_treats_punctuation_as_word() {
        check("hello,world foo", 0, true, WordKind::WORD, Some((0, 11))); // "hello,world"
        check("hello,world foo", 5, true, WordKind::WORD, Some((0, 11))); // comma is part of word
    }

    // ─────────────────────────────────────────────────────────────────────────
    // EDGE CASES
    // ─────────────────────────────────────────────────────────────────────────

    #[test]
    fn test_empty_text() {
        check("", 0, true, WordKind::Word, None);
    }

    #[test]
    fn test_single_char() {
        check("a", 0, true, WordKind::Word, Some((0, 1)));
    }

    #[test]
    fn test_whitespace_only() {
        check("   ", 1, true, WordKind::Word, Some((0, 3)));
    }

    #[test]
    fn test_cursor_past_end() {
        check("hello", 100, true, WordKind::Word, Some((0, 5))); // Clamps to last char
    }
}
