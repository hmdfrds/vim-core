//! Where Visual starts across an undo that leaves it on.

use crate::primitives::{Offset, SelectionRange};

/// The line and the byte column in it of the start of Visual.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VisualStart {
    line: usize,
    column: usize,
}

impl VisualStart {
    pub(crate) fn new(text: &str, area: SelectionRange) -> Self {
        let at = crate::primitives::text_util::snap_to_char_boundary(text, area.anchor().get());
        let before = text.get(..at).unwrap_or_default();
        let line_start = before.rfind('\n').map_or(0, |b| b + 1);
        Self {
            line: before.matches('\n').count(),
            column: at - line_start,
        }
    }

    /// The area to `cursor` in the `text` after the undo: from the same line
    /// and column, or the last ones there are (misc2.c `check_pos()`).
    pub(crate) fn area_to(self, text: &str, cursor: usize) -> SelectionRange {
        let mut line_start = 0;
        for (at, _) in text.match_indices('\n').take(self.line) {
            // The empty line after a final line break is no line of the file.
            if at + 1 < text.len() || cursor > at {
                line_start = at + 1;
            }
        }
        let rest = text.get(line_start..).unwrap_or_default();
        let line_end = rest.find('\n').map_or(text.len(), |len| line_start + len);
        let start = crate::primitives::text_util::snap_to_char_boundary(
            text,
            (line_start + self.column).min(line_end),
        );
        SelectionRange::new(Offset::new(start), Offset::new(cursor))
    }
}

#[cfg(test)]
mod tests {
    use crate::effects::Effect;
    use crate::execution::{parse_keys_from_string, InputContext, VimEngine};
    use crate::primitives::{Offset, SelectionRange};
    use crate::test_utils::SimpleDocument;

    /// A host that keeps the area as offsets and gives the old one after the
    /// undo, until an effect sets another.
    #[test]
    fn an_old_area_of_the_host_does_not_count_after_an_undo() {
        let old = SelectionRange::new(Offset::new(5), Offset::new(5));
        for (keys, start, head) in [("l", 3, 3), ("h", 3, 2), ("zzh", 3, 2), ("g-h", 3, 2)] {
            let mut engine = VimEngine::new();
            let mut press = |key: &str, text: &str, cursor, area: Option<SelectionRange>| {
                let doc = SimpleDocument::new(text);
                let mut effects = Vec::new();
                for key in parse_keys_from_string(key) {
                    let mut ctx = InputContext::new(&doc, cursor).validate_clamped();
                    if let Some(area) = area {
                        ctx = ctx.with_selection(area);
                    }
                    effects.extend(engine.process(key, ctx).effects.into_vec());
                }
                effects
            };
            for (key, text, cursor) in [
                ("Aa", "one", 0),
                ("b", "onea", 4),
                ("c", "oneab", 5),
                ("<Esc>", "oneabc", 6),
                ("v", "oneabc", 5),
            ] {
                press(key, text, cursor, None);
            }
            let effects = press("g-", "oneabc", 5, Some(old));
            assert!(effects.iter().any(|e| matches!(e, Effect::Undo { .. })));
            let effects = press(keys, "one", 3, Some(old));
            let area = effects.iter().rev().find_map(|e| match e {
                Effect::SetSelection { anchor, head, .. } => Some((anchor.get(), head.get())),
                _ => None,
            });
            assert!(
                area == Some((start, head)) || (keys == "l" && area.is_none()),
                "{keys}: {area:?}"
            );
        }
    }
}
