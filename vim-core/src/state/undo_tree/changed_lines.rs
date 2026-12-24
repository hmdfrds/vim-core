//! The lines an undo group changes, for what undo.c `u_undoredo()` does to
//! the marks.

use std::collections::VecDeque;
use std::ops::Range;

use crate::state::mark_snapshot::ReplacedLines;

/// The text around an edit, in the offsets of the text before it.
pub(crate) trait TextAround {
    /// The text of `range`, `None` when it is not known.
    fn get(&self, range: Range<usize>) -> Option<&str>;
    /// The start of the line `at` is on, `None` when not known.
    fn line_start(&self, at: usize) -> Option<usize>;
    /// Bytes from `from` to the end of its line, `None` when not known.
    fn to_line_end(&self, from: usize) -> Option<usize>;
    /// The length of the text.
    fn text_len(&self) -> usize;
}

impl TextAround for str {
    fn get(&self, range: Range<usize>) -> Option<&str> {
        self.get(range)
    }

    fn line_start(&self, at: usize) -> Option<usize> {
        Some(self.get(..at)?.rfind('\n').map_or(0, |i| i + 1))
    }

    fn to_line_end(&self, from: usize) -> Option<usize> {
        let rest = self.get(from..)?;
        Some(rest.find('\n').unwrap_or(rest.len()))
    }

    fn text_len(&self) -> usize {
        self.len()
    }
}

/// Everything between the first and the last change of a group, before and
/// after it.
#[derive(Debug, Clone)]
pub(super) struct ChangedLines {
    /// The same before and after the group.
    start: usize,
    old: Side,
    new: Side,
    /// The start of the line `start` is on, and of the one above it.
    line: usize,
    above: Option<usize>,
    /// Bytes from the end of the change to the end of its last line.
    to_line_end: usize,
    /// No line is below the end of the change: it is the end of the text, or
    /// only the last line break is behind it.
    behind: Behind,
    /// No whole line in the middle is unchanged.
    in_one_piece: bool,
    /// The edits it knows.
    pub(super) edits: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Behind {
    Nothing,
    LineBreak,
    Text,
}

/// The changed text before or after the group.
#[derive(Debug, Clone, Default)]
struct Side {
    end: usize,
    /// Where a line starts in it, less `shift`. The end counts, the start
    /// does not.
    starts: VecDeque<isize>,
    shift: isize,
}

/// The marks after an undo or a redo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LineMarks {
    /// `'[`
    pub(super) start: usize,
    /// `']`
    pub(super) end: usize,
    /// What it does to the other marks.
    pub(super) replaced: ReplacedLines,
}

/// The lines of one side, as a `u_entry_T` has them.
struct Block {
    lines: usize,
    first: usize,
    last: usize,
    end: usize,
}

fn starts_in(text: &str, at: usize) -> impl DoubleEndedIterator<Item = usize> + '_ {
    text.match_indices('\n').map(move |(i, _)| at + i + 1)
}

impl Side {
    fn first(&self) -> Option<usize> {
        self.at(0)
    }

    fn at(&self, i: usize) -> Option<usize> {
        self.starts
            .get(i)
            .map(|p| p.saturating_add(self.shift).cast_unsigned())
    }

    fn last(&self) -> Option<usize> {
        self.at(self.starts.len().checked_sub(1)?)
    }

    const fn stored(&self, start: usize) -> isize {
        start.cast_signed() - self.shift
    }

    /// Add `text`, which was unchanged so far, in front at `at`.
    fn add_front(&mut self, at: usize, text: &str) {
        for start in starts_in(text, at).rev() {
            self.starts.push_front(self.stored(start));
        }
    }

    /// Add `text`, which was unchanged so far, at the end.
    fn add_back(&mut self, text: &str) {
        for start in starts_in(text, self.end) {
            self.starts.push_back(self.stored(start));
        }
        self.end += text.len();
    }

    fn replace(&mut self, range: Range<usize>, new: &str) {
        let delta = new.len().cast_signed() - range.len().cast_signed();
        let (from, to) = (self.stored(range.start), self.stored(range.end));
        let from = self.starts.partition_point(|&p| p <= from);
        let to = self.starts.partition_point(|&p| p <= to);
        if from == 0 && to < self.starts.len() {
            self.starts.drain(..to);
            self.shift += delta;
            self.add_front(range.start, new);
        } else {
            let behind = self.starts.split_off(to);
            self.starts.truncate(from);
            for start in starts_in(new, range.start) {
                self.starts.push_back(self.stored(start));
            }
            self.starts.extend(behind.into_iter().map(|p| p + delta));
        }
        self.end = self.end.saturating_add_signed(delta);
    }
}

impl ChangedLines {
    /// The group changes nothing yet, but will at `at`.
    fn at(at: usize, text: &(impl TextAround + ?Sized)) -> Option<Self> {
        let side = Side {
            end: at,
            ..Side::default()
        };
        let mut lines = Self {
            start: at,
            old: side.clone(),
            new: side,
            line: 0,
            above: None,
            to_line_end: 0,
            behind: Behind::Nothing,
            in_one_piece: true,
            edits: 0,
        };
        lines.look_before(text)?;
        Some(lines)
    }

    fn look_before(&mut self, text: &(impl TextAround + ?Sized)) -> Option<()> {
        self.line = text.line_start(self.start)?;
        self.above = self.line.checked_sub(1).and_then(|at| text.line_start(at));
        // Only whole lines need the line above.
        let known = self.above.is_some() || self.line == 0 || self.line != self.start;
        known.then_some(())
    }

    fn look_behind(&mut self, text: &(impl TextAround + ?Sized)) -> Option<()> {
        self.to_line_end = text.to_line_end(self.new.end)?;
        self.behind = match text.text_len().saturating_sub(self.new.end) {
            0 => Behind::Nothing,
            1 if self.to_line_end == 0 => Behind::LineBreak,
            _ => Behind::Text,
        };
        Some(())
    }

    /// Add the edit that replaces `range` with `new`. `None` when the text
    /// around it is not known.
    pub(super) fn add(
        known: Option<Self>,
        range: Range<usize>,
        new: &str,
        text: &(impl TextAround + ?Sized),
    ) -> Option<Self> {
        let first = known.is_none();
        let mut lines = match known {
            Some(lines) => lines,
            None => Self::at(range.start, text)?,
        };
        if range.start < lines.start {
            let added = text.get(range.start..lines.start)?;
            let kept = range.end.saturating_sub(range.start).min(added.len());
            lines.in_one_piece &= !added.get(kept..)?.contains('\n');
            lines.old.add_front(range.start, added);
            lines.new.add_front(range.start, added);
            lines.start = range.start;
            lines.look_before(text)?;
        }
        let reaches_end = range.end >= lines.new.end;
        if range.end > lines.new.end {
            let added = text.get(lines.new.end..range.end)?;
            let kept = range.start.saturating_sub(lines.new.end);
            lines.in_one_piece &= !added.get(..kept)?.contains('\n');
            lines.old.add_back(added);
            lines.new.add_back(added);
        }
        if first || reaches_end {
            lines.look_behind(text)?;
        }
        lines.new.replace(range, new);
        lines.edits += 1;
        Some(lines)
    }

    /// What an undo leaves, and a redo.
    pub(super) fn marks(&self) -> (LineMarks, LineMarks) {
        let sides = [&self.old, &self.new];
        let empty = |side: &Side| side.end == self.start;
        let whole =
            self.line == self.start && sides.iter().all(|s| empty(s) || s.last() == Some(s.end));
        // The same lines, with the line break before them.
        let below = !whole
            && self.to_line_end == 0
            && sides
                .iter()
                .all(|s| empty(s) || s.first() == Some(self.start + 1));
        let [old, new] = sides.map(|side| {
            let breaks = side.starts.len();
            let last = side.last().unwrap_or(self.line);
            if whole {
                Block {
                    lines: breaks,
                    first: self.start,
                    last: breaks
                        .checked_sub(2)
                        .and_then(|i| side.at(i))
                        .unwrap_or(self.start),
                    end: side.end,
                }
            } else if below {
                Block {
                    lines: breaks,
                    first: self.start + 1,
                    last,
                    end: side.end + 1,
                }
            } else {
                Block {
                    lines: breaks + 1,
                    first: self.line,
                    last,
                    end: side.end + self.to_line_end + 1,
                }
            }
        });
        // With no line below the block, the last line is the one above it.
        let last_line = match self.behind {
            Behind::Nothing if whole => self.above,
            Behind::Nothing | Behind::LineBreak if below => Some(self.line),
            _ => None,
        };
        let go = |from: &Block, to: &Block| LineMarks {
            start: match last_line {
                // "b_op_start.lnum = ml_line_count" is the most it can be,
                // before the undo and after it.
                Some(line) if from.lines == 0 || to.lines == 0 => line,
                _ => to.first,
            },
            end: match last_line {
                Some(line) if to.lines == 0 => line,
                _ if to.lines == 0 => to.first,
                _ => to.last,
            },
            // "if (oldsize != newsize) mark_adjust(...)"
            replaced: ReplacedLines {
                range: from.first..from.end,
                deletes: from.lines != to.lines,
                scattered: !self.in_one_piece,
                delta: to.end.cast_signed() - from.end.cast_signed(),
            },
        };
        (go(&new, &old), go(&old, &new))
    }
}

#[cfg(test)]
#[path = "changed_lines_tests.rs"]
mod tests;
