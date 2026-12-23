//! Caret moves and selections a replay makes again on other text. They keep
//! what Vim keeps of a Visual area to repeat an operator on it (ops.c
//! `redo_VIsual`): a number of lines, and characters, a column or a line's
//! edge. One made inside a line stays inside a line.

use std::fmt;

use crate::commands::helpers::{line_end_for_offset, line_start_for_offset};
use crate::state::SelectionExtent;

/// The edge of a line a Shift key took the caret to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LineEdge {
    /// `<S-End>`.
    End,
    /// `<S-Home>` to the first non-blank.
    FirstNonBlank,
    /// `<S-Home>` to the first column.
    Start,
}

impl LineEdge {
    /// The offset of the edge on the line of `at`.
    fn of(self, text: &str, at: usize) -> usize {
        let start = line_start_for_offset(text, at);
        let end = line_end_for_offset(text, at);
        match self {
            Self::End => end,
            Self::Start => start,
            Self::FirstNonBlank => text[start..end]
                .find(|c| c != ' ' && c != '\t')
                .map_or(end, |i| start + i),
        }
    }

    /// The edge `<S-Home>` (`home`) or `<S-End>` left the caret at, if any.
    pub(super) fn reached(text: &str, at: usize, home: bool) -> Option<Self> {
        let edges: &[Self] = if home {
            &[Self::FirstNonBlank, Self::Start]
        } else {
            &[Self::End]
        };
        edges.iter().copied().find(|e| e.of(text, at) == at)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MoveTo {
    /// Characters on the same line, back when negative.
    Chars(i64),
    /// A column in characters.
    Column(u32),
    Edge(LineEdge),
}

/// A caret move relative to where it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TextMove {
    /// Line breaks crossed, back when negative.
    lines: i64,
    to: MoveTo,
}

fn count(s: &str) -> usize {
    s.chars().count()
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The offset `n` characters into `line`, or its end.
fn char_offset(line: &str, n: usize) -> usize {
    line.char_indices().nth(n).map_or(line.len(), |(i, _)| i)
}

/// The start of the line `lines` lines from that of `at`, stopped at the
/// first and last line of `text`, the empty one after a final line break
/// included.
fn line_from(text: &str, at: usize, lines: i64) -> usize {
    let mut start = line_start_for_offset(text, at);
    for _ in 0..lines.unsigned_abs() {
        let next = if lines < 0 {
            start
                .checked_sub(1)
                .map(|end| line_start_for_offset(text, end))
        } else {
            Some(line_end_for_offset(text, start) + 1).filter(|&next| next <= text.len())
        };
        let Some(next) = next else {
            break;
        };
        start = next;
    }
    start
}

/// The size of the text `span` an edit deleted after the caret: the
/// characters on its last line, and its line breaks.
pub(super) fn extent_forward(span: &str) -> (u32, u32) {
    let last = span.rsplit('\n').next().unwrap_or(span);
    (to_u32(count(last)), to_u32(span.matches('\n').count()))
}

/// The same for text before the caret, with the characters at the end of
/// the first line it reached back to.
pub(super) fn extent_back(span: &str) -> (u32, u32) {
    let first = span.split('\n').next().unwrap_or(span);
    (to_u32(count(first)), to_u32(span.matches('\n').count()))
}

/// Where an edit of that size after the caret `at` ends in `text`: as a
/// selection does, as many lines down and no further on the last one.
pub(super) fn reach_forward(text: &str, at: usize, chars: u32, lines: u32) -> usize {
    let to = if lines == 0 {
        MoveTo::Chars(i64::from(chars))
    } else {
        MoveTo::Column(chars)
    };
    let lines = i64::from(lines);
    TextMove { lines, to }.from(text, at)
}

/// The same back from `at`, counted from the end of the line it reaches.
pub(super) fn reach_back(text: &str, at: usize, chars: u32, lines: u32) -> usize {
    if lines == 0 {
        return TextMove::chars(-i64::from(chars)).from(text, at);
    }
    let start = line_from(text, at, -i64::from(lines));
    let line = &text[start..line_end_for_offset(text, start)];
    let kept = count(line).saturating_sub(chars as usize);
    (start + char_offset(line, kept)).min(at)
}

impl Default for TextMove {
    fn default() -> Self {
        Self::NONE
    }
}

impl TextMove {
    pub(super) const NONE: Self = Self::chars(0);

    pub(super) const fn chars(n: i64) -> Self {
        Self {
            lines: 0,
            to: MoveTo::Chars(n),
        }
    }

    /// The move from `from` to `to` in `text`, which a Shift key that
    /// stopped at `edge` made.
    pub(super) fn between(text: &str, from: usize, to: usize, edge: Option<LineEdge>) -> Self {
        let span = text.get(from.min(to)..from.max(to)).unwrap_or_default();
        let signed = |n: usize| {
            let n = i64::try_from(n).unwrap_or(i64::MAX);
            if to < from {
                -n
            } else {
                n
            }
        };
        let lines = signed(span.matches('\n').count());
        let to = match edge {
            Some(edge) => MoveTo::Edge(edge),
            None if lines == 0 => MoveTo::Chars(signed(count(span))),
            None => {
                let line = &text[line_start_for_offset(text, to)..to];
                MoveTo::Column(u32::try_from(count(line)).unwrap_or(u32::MAX))
            }
        };
        Self { lines, to }
    }

    pub(super) fn is_none(self) -> bool {
        self == Self::NONE
    }

    /// Whether the move goes to its line's end, as `<S-End>` does.
    pub(super) fn to_line_end(self) -> bool {
        self.to == MoveTo::Edge(LineEdge::End)
    }

    /// Where the move from `at` goes in `text`: as many lines, stopped at
    /// the first and last one, then the same column, stopped at the line's
    /// end. A move over lines with none left stays at `at` rather than turn
    /// back.
    pub(super) fn from(self, text: &str, at: usize) -> usize {
        let line = line_from(text, at, self.lines);
        let end = line_end_for_offset(text, line);
        let to = match self.to {
            MoveTo::Edge(edge) => edge.of(text, line),
            MoveTo::Column(n) => line + char_offset(&text[line..end], n as usize),
            MoveTo::Chars(n) => {
                let by = usize::try_from(n.unsigned_abs()).unwrap_or(usize::MAX);
                if n < 0 {
                    let before = &text[line..at];
                    line + char_offset(before, count(before).saturating_sub(by))
                } else {
                    at + char_offset(&text[at..end], by)
                }
            }
        };
        match self.lines {
            0 => to,
            n if n < 0 => to.min(at),
            _ => to.max(at),
        }
    }

    /// Read what [`Display`](fmt::Display) writes.
    pub(super) fn parse(s: &str) -> Option<Self> {
        let (lines, to) = match s.split_once('j') {
            Some((lines, to)) => (lines.parse().ok().filter(|&n| n != 0)?, to),
            None => (0, s),
        };
        let to = match to {
            "$" => MoveTo::Edge(LineEdge::End),
            "^" => MoveTo::Edge(LineEdge::FirstNonBlank),
            "|" => MoveTo::Edge(LineEdge::Start),
            n if lines == 0 => MoveTo::Chars(n.parse().ok()?),
            n => MoveTo::Column(n.parse().ok()?),
        };
        Some(Self { lines, to })
    }
}

/// `-3` for three characters back, `2j5` for column 5 two lines down; `$`,
/// `^` and `|` for a line's end, first non-blank and first column.
impl fmt::Display for TextMove {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.lines != 0 {
            write!(f, "{}j", self.lines)?;
        }
        match self.to {
            MoveTo::Chars(n) => write!(f, "{n}"),
            MoveTo::Column(n) => write!(f, "{n}"),
            MoveTo::Edge(LineEdge::End) => f.write_str("$"),
            MoveTo::Edge(LineEdge::FirstNonBlank) => f.write_str("^"),
            MoveTo::Edge(LineEdge::Start) => f.write_str("|"),
        }
    }
}

impl SelectionExtent {
    /// The extent of `start..end` in `text`.
    pub(super) fn of(
        text: &str,
        start: usize,
        end: usize,
        to_line_end: bool,
        caret_first: bool,
    ) -> Self {
        let span = text.get(start..end).unwrap_or_default();
        let (columns, lines) = extent_forward(span);
        Self {
            lines,
            columns,
            to_line_end,
            caret_first,
        }
    }

    /// Where a selection of this extent from `at` ends: forward, as Vim
    /// repeats a Visual operator from the cursor.
    pub(super) fn end_from(self, text: &str, at: usize) -> usize {
        if !self.to_line_end {
            return reach_forward(text, at, self.columns, self.lines);
        }
        let (lines, to) = (i64::from(self.lines), MoveTo::Edge(LineEdge::End));
        TextMove { lines, to }.from(text, at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "one two\n\n\t\té四x\nlast\n";

    #[test]
    fn a_move_inside_a_line_stays_there() {
        for (by, at, want) in [
            (3, 0, 3),
            (99, 0, 7),
            (99, 8, 8),
            (-99, 8, 8),
            (-2, 16, 11),
            (-99, 16, 9),
        ] {
            assert_eq!(TextMove::chars(by).from(TEXT, at), want, "{by} from {at}");
        }
        for (edge, at, want) in [
            (LineEdge::End, 9, 17),
            (LineEdge::FirstNonBlank, 17, 11),
            (LineEdge::FirstNonBlank, 9, 11),
            (LineEdge::Start, 17, 9),
        ] {
            let m = TextMove::between(TEXT, 0, 0, Some(edge));
            assert_eq!(m.from(TEXT, at), want, "{edge:?} from {at}");
        }
    }

    #[test]
    fn a_move_over_lines_stops_at_the_first_and_last() {
        let down = TextMove::between(TEXT, 2, 11, None);
        assert_eq!(down.to_string(), "2j2");
        assert_eq!(down.from(TEXT, 0), 11);
        assert_eq!(down.from(TEXT, 8), 20, "one line left");
        assert_eq!(
            down.from(TEXT, 21),
            23,
            "the empty line after the last line break"
        );
        assert_eq!(down.from(TEXT, 23), 23, "none left");
        let up = TextMove::between(TEXT, 11, 2, None);
        assert_eq!(up.to_string(), "-2j2");
        assert_eq!(up.from(TEXT, 19), 8);
        assert_eq!(up.from(TEXT, 23), 11, "from the empty last line");
        assert_eq!(up.from(TEXT, 1), 1, "none left");
    }

    #[test]
    fn moves_round_trip() {
        for s in ["0", "-3", "12", "$", "^", "|", "2j5", "-1j$", "1j^"] {
            assert_eq!(
                TextMove::parse(s).map(|m| m.to_string()).as_deref(),
                Some(s)
            );
        }
        for s in ["", "j", "0j3", "x", "1jx", "2j-1"] {
            assert_eq!(TextMove::parse(s), None, "{s}");
        }
    }

    #[test]
    fn an_edge_is_where_the_key_stopped() {
        assert_eq!(
            LineEdge::reached(TEXT, 11, true),
            Some(LineEdge::FirstNonBlank)
        );
        assert_eq!(LineEdge::reached(TEXT, 9, true), Some(LineEdge::Start));
        assert_eq!(LineEdge::reached(TEXT, 7, false), Some(LineEdge::End));
        assert_eq!(LineEdge::reached(TEXT, 5, false), None);
    }

    /// The size of an edit is as many lines, then only the characters it
    /// took on the last one.
    #[test]
    fn an_edit_reaches_as_many_lines() {
        assert_eq!(extent_forward("ab\ncd\né"), (1, 2));
        assert_eq!(extent_back("ab\ncd\né"), (2, 2));
        assert_eq!(extent_back("aé"), (2, 0));
        for (at, chars, lines, forward, back) in [
            (0, 9, 0, 7, 0),
            (3, 0, 1, 8, 3),
            (9, 2, 1, 20, 8),
            (18, 2, 1, 23, 13),
            (18, 9, 2, 23, 8),
            (18, 2, 9, 23, 5),
            (20, 0, 1, 23, 17),
            (23, 0, 1, 23, 22),
        ] {
            let tag = format!("{chars} {lines} from {at}");
            assert_eq!(reach_forward(TEXT, at, chars, lines), forward, "{tag}");
            assert_eq!(reach_back(TEXT, at, chars, lines), back, "{tag}");
        }
    }

    #[test]
    fn an_extent_reaches_forward() {
        let e = SelectionExtent::of(TEXT, 2, 11, false, false);
        assert_eq!((e.lines, e.columns), (2, 2));
        assert_eq!(e.end_from(TEXT, 0), 11);
        let e = SelectionExtent::of(TEXT, 0, 7, false, true);
        assert_eq!(e.end_from(TEXT, 9), 17);
        assert_eq!(e.end_from(TEXT, 8), 8);
    }
}
