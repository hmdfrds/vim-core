//! A text after some edits, without a copy of the whole text: the part
//! before the first edit and the part after the last are borrowed, and
//! only the span the edits rewrote is owned.

use crate::effects::Effect;

/// `head`, then `span`, then `tail`, as the edits left the text.
pub(in crate::execution) struct EditedText<'a> {
    head: &'a str,
    span: String,
    tail: &'a str,
}

impl<'a> EditedText<'a> {
    /// `text` after the `Insert`, `Delete` and `Replace` effects in
    /// `effects`, applied in order, each in the text the ones before it
    /// left. With `clamp`, an offset past the end means the end and an
    /// empty deletion is skipped; without, such an edit gives `None`, as an
    /// edit off a character boundary does.
    pub(in crate::execution) fn new(
        text: &'a str,
        effects: &[Effect],
        clamp: bool,
    ) -> Option<Self> {
        let edits = effects.iter().filter_map(|e| match e {
            Effect::Insert { offset, text } => Some((offset.get(), offset.get(), text.as_str())),
            // With `clamp` an empty deletion is no edit, wherever it is.
            Effect::Delete { range } if clamp && range.is_empty() => None,
            Effect::Delete { range } => Some((range.start().get(), range.end().get(), "")),
            Effect::Replace { range, text } => {
                Some((range.start().get(), range.end().get(), text.as_str()))
            }
            _ => None,
        });
        // Every edit starts at or after `lo`, so the text before it is the
        // same in every text an edit sees.
        let lo = edits.clone().map(|(start, _, _)| start).min();
        let lo = match lo {
            Some(lo) if clamp => lo.min(text.len()),
            Some(lo) => lo,
            None => text.len(),
        };
        let head = text.get(..lo)?;
        let mut span = String::new();
        // Where in `text` the span ends: the text past it is untouched.
        let mut hi = lo;
        for (start, end, insert) in edits {
            let len = lo + span.len() + (text.len() - hi);
            let (start, end) = if clamp {
                let (start, end) = (start.min(len), end.min(len));
                if start > end {
                    continue;
                }
                (start, end)
            } else if start <= end && end <= len {
                (start, end)
            } else {
                return None;
            };
            let (start, end) = (start - lo, end - lo);
            if end > span.len() {
                let to = hi + (end - span.len());
                span.push_str(text.get(hi..to)?);
                hi = to;
            }
            span.get(start..end)?;
            span.replace_range(start..end, insert);
        }
        Some(Self {
            head,
            span,
            tail: text.get(hi..)?,
        })
    }

    pub(in crate::execution) const fn len(&self) -> usize {
        self.head.len() + self.span.len() + self.tail.len()
    }

    const fn parts(&self) -> [(usize, &str); 3] {
        let at_tail = self.head.len() + self.span.len();
        [
            (0, self.head),
            (self.head.len(), self.span.as_str()),
            (at_tail, self.tail),
        ]
    }

    /// The bytes of the text, in order.
    pub(in crate::execution) fn bytes(&self) -> impl DoubleEndedIterator<Item = u8> + '_ {
        self.head
            .bytes()
            .chain(self.span.bytes())
            .chain(self.tail.bytes())
    }

    pub(in crate::execution) fn is_char_boundary(&self, at: usize) -> bool {
        self.parts().iter().any(|&(base, part)| {
            at >= base && at <= base + part.len() && part.is_char_boundary(at - base)
        })
    }

    /// The text from `from` to `to`, `None` off a character boundary.
    pub(in crate::execution) fn slice(&self, from: usize, to: usize) -> Option<String> {
        let mut out = String::with_capacity(to.saturating_sub(from));
        self.push_slice(&mut out, from, to)?;
        Some(out)
    }

    /// Append the text from `from` to `to` to `out`, `None` off a
    /// character boundary.
    pub(in crate::execution) fn push_slice(
        &self,
        out: &mut String,
        from: usize,
        to: usize,
    ) -> Option<()> {
        if from > to || to > self.len() {
            return None;
        }
        for (base, part) in self.parts() {
            let a = from.clamp(base, base + part.len()) - base;
            let b = to.clamp(base, base + part.len()) - base;
            out.push_str(part.get(a..b)?);
        }
        Some(())
    }

    /// The line `at` is on, counted from 0.
    pub(in crate::execution) fn line_of(&self, at: usize) -> usize {
        self.parts()
            .iter()
            .map(|&(base, part)| {
                let n = at.clamp(base, base + part.len()) - base;
                memchr::memchr_iter(b'\n', part.as_bytes().get(..n).unwrap_or_default()).count()
            })
            .sum()
    }

    /// The start of the line `at` is on, and its end before the line break.
    pub(in crate::execution) fn line_bounds(&self, at: usize) -> (usize, usize) {
        let parts = self.parts();
        let start = parts
            .iter()
            .rev()
            .find_map(|&(base, part)| {
                let n = at.clamp(base, base + part.len()) - base;
                memchr::memrchr(b'\n', part.as_bytes().get(..n).unwrap_or_default())
                    .map(|i| base + i + 1)
            })
            .unwrap_or(0);
        let end = parts
            .iter()
            .find_map(|&(base, part)| {
                let n = at.clamp(base, base + part.len()) - base;
                memchr::memchr(b'\n', part.as_bytes().get(n..).unwrap_or_default())
                    .map(|i| base + n + i)
            })
            .unwrap_or_else(|| self.len());
        (start, end)
    }
}

#[cfg(test)]
mod tests {
    use super::EditedText;
    use crate::commands::insert::wrap::apply_text_effects;
    use crate::effects::Effect;
    use crate::primitives::{Offset, Range};

    fn ins(at: usize, text: &str) -> Effect {
        Effect::Insert {
            offset: Offset::new(at),
            text: text.into(),
        }
    }

    fn del(from: usize, to: usize) -> Effect {
        Effect::Delete {
            range: Range::new(Offset::new(from), Offset::new(to)),
        }
    }

    fn rep(from: usize, to: usize, text: &str) -> Effect {
        Effect::Replace {
            range: Range::new(Offset::new(from), Offset::new(to)),
            text: text.into(),
        }
    }

    fn whole(e: &EditedText<'_>) -> String {
        e.slice(0, e.len()).unwrap_or_default()
    }

    #[test]
    fn matches_the_text_the_edits_make() {
        let text = "one\ntwo\tx\nthree\nfour\n";
        let cases: Vec<Vec<Effect>> = vec![
            vec![],
            vec![ins(5, "A")],
            vec![ins(0, "\n")],
            vec![ins(text.len(), "end")],
            vec![del(4, 8)],
            vec![rep(4, 7, "zz\nyy"), ins(1, "q")],
            vec![ins(14, "x"), del(2, 6), rep(10, 12, "")],
            vec![del(0, text.len()), ins(0, "all")],
            vec![ins(3, "é"), del(3, 5)],
        ];
        for effects in cases {
            let want = apply_text_effects(text, &effects).unwrap_or_default();
            let got =
                EditedText::new(text, &effects, false).unwrap_or_else(|| panic!("{effects:?}"));
            assert_eq!(whole(&got), want, "{effects:?}");
            assert_eq!(got.len(), want.len());
            assert!(got.bytes().eq(want.bytes()));
            assert!(got.bytes().rev().eq(want.bytes().rev()));
            for at in 0..=want.len() {
                assert_eq!(got.is_char_boundary(at), want.is_char_boundary(at));
                assert_eq!(
                    got.line_of(at),
                    crate::commands::helpers::line_of(&want, at)
                );
                let start = want[..at].rfind('\n').map_or(0, |i| i + 1);
                let end = want[at..].find('\n').map_or(want.len(), |i| at + i);
                if want.is_char_boundary(at) {
                    assert_eq!(got.line_bounds(at), (start, end), "{effects:?} {at}");
                }
            }
        }
    }

    #[test]
    fn edits_past_the_end_clamp_or_fail() {
        let text = "abc";
        assert!(EditedText::new(text, &[del(1, 9)], false).is_none());
        assert!(EditedText::new(text, &[ins(1, "é"), del(2, 3)], false).is_none());
        let got = EditedText::new(text, &[del(1, 9), ins(7, "z")], true);
        assert_eq!(got.map(|e| whole(&e)).as_deref(), Some("az"));
    }

    /// With `clamp`, an empty deletion anywhere is no edit, as it was when
    /// the column correction rebuilt the whole text.
    #[test]
    fn an_empty_deletion_at_or_past_the_end_clamps() {
        let cases: [(&str, Vec<Effect>, &str); 6] = [
            ("abc", vec![del(3, 3)], "abc"),
            ("abc", vec![del(9, 9)], "abc"),
            ("abc", vec![ins(1, "x"), del(9, 9)], "axbc"),
            ("abc", vec![del(1, 3), del(3, 3)], "a"),
            ("é", vec![del(1, 1)], "é"),
            ("aé", vec![ins(0, "z"), del(3, 3)], "zaé"),
        ];
        for (text, effects, want) in cases {
            let got = EditedText::new(text, &effects, true).map(|e| whole(&e));
            assert_eq!(got.as_deref(), Some(want), "{text:?} {effects:?}");
        }
    }
}
