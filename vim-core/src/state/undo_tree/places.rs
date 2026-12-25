use smallvec::SmallVec;

use crate::primitives::{byte_delta, Offset, UndoCursorStrategy};

/// Where an undo and a redo of a group put one of its several cursors.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CursorPlace {
    /// In the text before the group.
    undo: Offset,
    /// The first edit made for the cursor, in the text as it is now.
    edit: Offset,
    /// How far behind `edit` a redo goes.
    behind: usize,
    /// Where the command left the cursor. A redo goes no further.
    last: Option<Offset>,
    by_edit: bool,
    edited: bool,
    /// Made without the edits of the command.
    pub(super) guessed: bool,
}

pub(super) type CursorPlaces = SmallVec<[CursorPlace; 1]>;

impl CursorPlace {
    /// The place of a cursor at `head` that a command leaves at `after`, with
    /// `edit` its first edit in the text before the command.
    pub(crate) fn new(
        strategy: UndoCursorStrategy,
        head: Offset,
        edit: Option<Offset>,
        after: Option<Offset>,
    ) -> Self {
        let first = edit.unwrap_or(head);
        let (undo, first, behind, last) = match strategy {
            UndoCursorStrategy::FirstEdit => (first, first, 0, None),
            UndoCursorStrategy::At(at) => (at, first, 0, after),
            UndoCursorStrategy::EntryPosition => {
                let first = first.min(head);
                (head, first, head.get() - first.get(), None)
            }
        };
        Self {
            undo,
            edit: first,
            behind,
            last,
            by_edit: strategy == UndoCursorStrategy::FirstEdit,
            edited: edit.is_some(),
            guessed: false,
        }
    }

    /// The place of a cursor at `head` when the command did not give one.
    pub(super) fn guess(strategy: UndoCursorStrategy, head: Offset) -> Self {
        Self {
            guessed: true,
            ..Self::new(strategy, head, None, None)
        }
    }

    pub(super) const fn undo(&self) -> Offset {
        self.undo
    }

    /// Where a redo goes, once the group is complete.
    pub(super) fn redo(&self) -> Offset {
        let at = self.edit.saturating_add_raw(self.behind);
        self.last.map_or(at, |last| at.min(last))
    }

    /// Follow an edit that puts `new_len` bytes in place of the `old_len` at
    /// `at`. A `typed` one that takes text before the first edit is the
    /// cursor's own, a backspace, and the new first edit.
    pub(super) fn follow(&mut self, at: usize, old_len: usize, new_len: usize, typed: bool) {
        let edit = self.edit.get();
        if at >= edit {
            return;
        }
        let end = at + old_len;
        if typed && new_len == 0 && end >= edit {
            self.start_at(Offset::new(at));
        } else if end > edit {
            self.edit = Offset::new(at);
        } else {
            self.edit = Offset::new(edit - old_len + new_len);
        }
    }

    /// Go on with the place of the same cursor in a later command.
    pub(super) fn go_on(&mut self, later: &Self) {
        self.last = None;
        if later.edited && (!self.edited || later.edit < self.edit) {
            self.start_at(later.edit);
            self.edited = true;
        }
    }

    fn start_at(&mut self, edit: Offset) {
        if self.by_edit {
            let moved = byte_delta::delta(edit.get(), self.edit.get());
            self.undo = Offset::new(self.undo.get().saturating_add_signed(moved));
            self.edit = edit;
        }
    }
}
