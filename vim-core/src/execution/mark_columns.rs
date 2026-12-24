//! Keeps marks on their line when an edit shortens it.
//!
//! Vim's marks are a line and a column. An edit inside a line leaves the
//! column alone, and a column past the text is clamped when the mark is used
//! (mark.c `mark_adjust()`, cursor.c `check_cursor_col()`). A byte offset
//! cannot hold such a column: it would point into the next line, or inside a
//! character. The mark is clamped here instead, and [`Mark::past_end`] keeps
//! the rest of its column for when the line grows again.

use std::borrow::Cow;
use std::ops::Range;

use crate::effects::Effect;
use crate::primitives::text_util::snap_to_char_boundary;
use crate::primitives::{Mark, MarkName, Offset};
use crate::state::{TextAround, VimState};

/// The document while a batch of edits is applied to its text at the start
/// of the batch. It knows every line but those between the edits made so far.
pub(super) struct BatchText<'a> {
    original: &'a str,
    /// What the edits so far cover, in current offsets.
    edited: Option<(usize, usize)>,
    /// `edited` is known to start with a line break.
    starts_with_break: bool,
    /// `edited` is known to end with one.
    ends_with_break: bool,
    /// Bytes added before the text behind `edited`.
    delta: isize,
    /// The line of the last edit: its start and its text.
    line: Option<(usize, String)>,
}

impl<'a> BatchText<'a> {
    pub(super) const fn new(original: &'a str) -> Self {
        Self {
            original,
            edited: None,
            starts_with_break: false,
            ends_with_break: false,
            delta: 0,
            line: None,
        }
    }

    /// The line around `at` without its line break, `None` when unknown.
    fn line_at(&self, at: usize) -> Option<(usize, Cow<'_, str>)> {
        if let Some((start, line)) = &self.line {
            if (*start..=start + line.len()).contains(&at) {
                return Some((*start, Cow::Borrowed(line)));
            }
        }
        let behind = self.edited.is_some_and(|(_, end)| at >= end);
        let shift = if behind { self.delta } else { 0 };
        let in_original = at.checked_add_signed(-shift)?;
        let before = self.original.get(..in_original)?;
        let after = self.original.get(in_original..)?;
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        let end = in_original + after.find('\n').unwrap_or(after.len());
        let here = start.checked_add_signed(shift)?;
        let known = self
            .edited
            .is_none_or(|(from, to)| at + (end - in_original) < from || here > to);
        known.then(|| (here, Cow::Borrowed(&self.original[start..end])))
    }

    /// The first line of what an edit leaves: its start, its length before
    /// the edit and its new text.
    fn line_after(&self, pos: usize, old_len: usize, new: &str) -> Option<(usize, usize, String)> {
        let (start, line) = self.line_at(pos)?;
        let mut after = line.get(..pos - start)?.to_owned();
        if let Some((first, _)) = new.split_once('\n') {
            after.push_str(first);
        } else {
            after.push_str(new);
            let (tail_start, tail) = self.line_at(pos + old_len)?;
            after.push_str(tail.get(pos + old_len - tail_start..)?);
        }
        Some((start, line.len(), after))
    }

    /// The marks behind the first line of an edit that keeps the number of
    /// lines, with the start and the text of their line after it.
    fn kept_lines(
        &self,
        state: &VimState,
        first_end: usize,
        pos: usize,
        old_len: usize,
        new: &str,
    ) -> Vec<(MarkName, usize, String, usize)> {
        let end = pos + old_len;
        let untouched = self.edited.is_none_or(|(from, to)| end < from || pos > to);
        if first_end >= end || !untouched {
            return Vec::new();
        }
        let behind = self.edited.is_some_and(|(_, to)| pos > to);
        let shift = if behind { self.delta } else { 0 };
        let old = pos
            .checked_add_signed(-shift)
            .and_then(|from| self.original.get(from..from + old_len))
            .unwrap_or_default();
        let lines = |text: &str| text.matches('\n').count();
        let (Some((last_start, last)), true) = (self.line_at(end), lines(old) == lines(new)) else {
            return Vec::new();
        };
        let keep = |(name, mark): (MarkName, Mark)| {
            let at = mark.offset().get();
            if at <= first_end || at > last_start + last.len() {
                return None;
            }
            let (line_start, _) = self.line_at(at)?;
            let before = old.get(..line_start.checked_sub(pos)?)?;
            let from = new
                .match_indices('\n')
                .nth(lines(before).checked_sub(1)?)
                .map(|(i, _)| i + 1)?;
            let mut line = new[from..].split('\n').next()?.to_owned();
            if lines(before) == lines(new) {
                line.push_str(last.get(end - last_start..)?);
            }
            Some((name, pos + from, line, at - line_start + mark.past_end()))
        };
        state.marks().with_columns().filter_map(keep).collect()
    }

    fn record(&mut self, pos: usize, old_len: usize, new: &str, line: Option<(usize, String)>) {
        let delta = new.len().cast_signed() - old_len.cast_signed();
        let (from, to) = self.edited.map_or((pos, pos + new.len()), |(from, to)| {
            let to = to.max(pos + old_len).saturating_add_signed(delta);
            (from.min(pos), to.max(pos + new.len()))
        });
        if self.edited.is_none_or(|(from, _)| pos <= from) {
            self.starts_with_break = new.starts_with('\n');
        }
        if self.edited.is_none_or(|(_, to)| pos + old_len >= to) {
            self.ends_with_break = new.ends_with('\n');
        }
        self.edited = Some((from, to));
        self.delta += delta;
        self.line = line;
    }

    /// Run `apply`, which makes the edit of `effect` in `state`, and put the
    /// marks it leaves on the edited line at a character of that line.
    pub(super) fn keep_marks<R>(
        &mut self,
        state: &mut VimState,
        edit: Option<TextEdit>,
        apply: impl FnOnce(&mut VimState) -> R,
    ) -> R {
        let Some(TextEdit { pos, old_len, new }) = edit else {
            return apply(state);
        };
        state
            .undo_tree_mut()
            .note_changed_lines(pos..pos + old_len, &new, self);
        let Some((start, len_before, line)) = self.line_after(pos, old_len, &new) else {
            let result = apply(state);
            self.record(pos, old_len, &new, None);
            return result;
        };
        let on_line: Vec<(MarkName, Mark)> = state
            .marks()
            .with_columns()
            .filter(|(_, mark)| (start..=start + len_before).contains(&mark.offset().get()))
            .collect();
        // New text with as many lines as the old keeps them: a mark stays on
        // its line, and `(name, line start, line, column)` is where.
        let kept = self.kept_lines(state, start + len_before, pos, old_len, &new);
        // A Visual mark in deleted lines goes to the line of the edit and
        // keeps its column.
        let deleted: Vec<(MarkName, usize)> = [MarkName::VISUAL_START, MarkName::VISUAL_END]
            .into_iter()
            .filter_map(|name| {
                let mark = state.marks().get(name)?;
                let at = mark.offset().get();
                let inside = at > start + len_before && at < pos + old_len;
                let (mark_line, _) = inside.then(|| self.line_at(at)).flatten()?;
                Some((name, at - mark_line + mark.past_end()))
            })
            .collect();

        let result = apply(state);

        let place = |column: usize| on_character(start, &line, column);
        for (name, before) in on_line {
            let column = before.offset().get() - start + before.past_end();
            let stayed = |now: Mark| now.offset() == before.offset();
            state.marks_mut().move_if(name, stayed, place(column));
        }
        for (name, column) in deleted {
            state.marks_mut().move_if(name, |_| true, place(column));
        }
        for (name, start, line, column) in kept {
            let to = on_character(start, &line, column);
            state.marks_mut().move_if(name, |_| true, to);
        }
        let line = (!new.contains('\n')).then_some((start, line));
        self.record(pos, old_len, &new, line);
        result
    }
}

impl TextAround for BatchText<'_> {
    fn get(&self, range: Range<usize>) -> Option<&str> {
        let shift = match self.edited {
            Some((from, _)) if range.end <= from => 0,
            Some((_, to)) if range.start >= to => self.delta,
            Some(_) => return None,
            None => 0,
        };
        let at = |offset: usize| offset.checked_add_signed(-shift);
        self.original.get(at(range.start)?..at(range.end)?)
    }

    fn line_start(&self, at: usize) -> Option<usize> {
        if let Some(before) = self.get(0..at) {
            return before.line_start(at);
        }
        let end = self.edited?.1;
        let behind = self.get(end..at)?;
        let at_edited = self.ends_with_break.then_some(end);
        behind.rfind('\n').map(|i| end + i + 1).or(at_edited)
    }

    fn to_line_end(&self, from: usize) -> Option<usize> {
        if let Some(rest) = self.get(from..self.text_len()) {
            return Some(rest.find('\n').unwrap_or(rest.len()));
        }
        let before = self.get(from..self.edited?.0)?;
        let at_edited = self.starts_with_break.then_some(before.len());
        before.find('\n').or(at_edited)
    }

    fn text_len(&self) -> usize {
        self.original.len().saturating_add_signed(self.delta)
    }
}

/// The mark in `column` of the line `line` that starts at `start`.
fn on_character(start: usize, line: &str, column: usize) -> Mark {
    let at = snap_to_char_boundary(line, column.min(line.len()));
    Mark::new(Offset::new(start + at)).with_past_end(column - at)
}

/// A text change, in the offsets of the text before it.
pub(super) struct TextEdit {
    pub(super) pos: usize,
    pub(super) old_len: usize,
    pub(super) new: crate::VimString,
}

impl TextEdit {
    pub(super) fn of(effect: &Effect) -> Option<Self> {
        let (pos, old_len, new) = match effect {
            Effect::Insert { offset, text } => (offset.get(), 0, text.clone()),
            Effect::Delete { range } => (
                range.start().get(),
                range.len(),
                crate::VimString::default(),
            ),
            Effect::Replace { range, text } => (range.start().get(), range.len(), text.clone()),
            _ => return None,
        };
        Some(Self { pos, old_len, new })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(text: &str, edits: &[(usize, usize, &str)]) {
        let mut now = text.to_owned();
        let mut batch = BatchText::new(text);
        for &(pos, old_len, new) in edits {
            let line = batch.line_after(pos, old_len, new);
            now.replace_range(pos..pos + old_len, new);
            if let Some((start, _, line)) = &line {
                let start_now = now[..pos].rfind('\n').map_or(0, |i| i + 1);
                let len = now[start_now..].find('\n').unwrap_or(now.len() - start_now);
                assert_eq!(*start, start_now, "{text:?} {edits:?}");
                assert_eq!(line, &now[start_now..start_now + len], "{text:?} {edits:?}");
            }
            let line = line.filter(|_| !new.contains('\n'));
            batch.record(
                pos,
                old_len,
                new,
                line.map(|(start, _, line)| (start, line)),
            );
            assert_eq!(batch.text_len(), now.len());
            for at in (0..=now.len()).filter(|&at| now.is_char_boundary(at)) {
                if let Some((start, line)) = batch.line_at(at) {
                    assert!(now[start..].starts_with(&*line), "{at} {text:?} {edits:?}");
                    assert!(start == 0 || now[..start].ends_with('\n'));
                    let end = start + line.len();
                    assert!(end == now.len() || now[end..].starts_with('\n'));
                }
                if let Some(start) = batch.line_start(at) {
                    assert_eq!(
                        Some(start),
                        now.as_str().line_start(at),
                        "{at} {text:?} {edits:?}"
                    );
                }
                if let Some(end) = batch.to_line_end(at) {
                    assert_eq!(
                        Some(end),
                        now.as_str().to_line_end(at),
                        "{at} {text:?} {edits:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_batch_knows_the_lines_outside_its_edits() {
        let text = "€a\nbb\n\ncc€\ndd\n";
        let edits = [
            (0, 3, "xy"),
            (4, 1, "é"),
            (4, 3, ""),
            (7, 0, "\t"),
            (10, 4, "z"),
            (3, 0, "n\nm"),
            (15, 0, "q"),
            (0, 0, "\n"),
            (15, 0, "k\n"),
        ];
        for &a in &edits {
            for &b in &edits {
                for &c in &edits {
                    let fits = |t: &str, (pos, len, _): (usize, usize, &str)| {
                        t.get(pos..pos + len).is_some()
                    };
                    let mut now = text.to_owned();
                    let mut kept = Vec::new();
                    for e in [a, b, c] {
                        if fits(&now, e) {
                            now.replace_range(e.0..e.0 + e.1, e.2);
                            kept.push(e);
                        }
                    }
                    apply(text, &kept);
                }
            }
        }
    }
}
