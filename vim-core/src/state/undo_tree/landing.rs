//! Where an undo or a redo of one change of several nodes leaves the cursor
//! and the change marks. Vim has one header with an entry for each of them
//! (undo.c `u_undoredo()`).

use super::{Offset, UndoStep};

/// What the nodes of a change gone over so far leave.
#[derive(Debug, Clone, Default)]
pub(super) struct Landing {
    start: Option<Offset>,
    end: Option<Offset>,
    dot: Option<Offset>,
    edit: Option<Offset>,
    /// The next node starts another change.
    done: bool,
}

impl Landing {
    /// Go over the next node, and put `step` where the change is after it.
    pub(super) fn go_on(&mut self, step: &mut UndoStep) {
        if std::mem::replace(&mut self.done, !step.goes_on) {
            *self = Self {
                done: self.done,
                ..Self::default()
            };
        }
        let moved = |at: Offset| match step.below {
            Some((from, delta)) if at.get() >= from => {
                Offset::new(at.get().saturating_add_signed(delta))
            }
            _ => at,
        };
        let first = self.start.is_none() && self.edit.is_none();
        let either = |old: Option<Offset>,
                      new: Option<Offset>,
                      pick: fn(Offset, Offset) -> Offset| {
            match (old.map(moved), new) {
                (Some(old), Some(new)) => Some(pick(old, new)),
                (old, new) => old.or(new),
            }
        };
        self.start = either(self.start, step.change_mark_start, Offset::min);
        self.end = either(self.end, step.change_mark_end, Offset::max);
        self.edit = either(self.edit, step.first_edit_offset, Offset::min);
        // The entry gone over last calls `changed_lines()` last.
        self.dot = step.mark_dot.or(self.dot);

        if let (false, false, Some(edit), [cursor]) = (
            first,
            step.keeps_cursor,
            self.edit,
            step.cursors.as_mut_slice(),
        ) {
            *cursor = edit;
        }
        step.landing_marks = self.change_marks();
    }

    /// The start marks `'[`, `']` and `'.` get, `None` without a known edit.
    fn change_marks(&self) -> Option<[Offset; 3]> {
        let start = self.start?;
        let end = self.end.unwrap_or(start);
        // Below the last line, `'.` would be past the text.
        Some([start, end, self.dot.unwrap_or(start).min(end)])
    }
}
