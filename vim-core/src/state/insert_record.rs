//! What each key of an Insert session did, the record that `.`, a count at
//! `<Esc>` and `<C-a>` replay. Vim keeps the keys in its redo buffer
//! (getchar.c `AppendToRedobuff()`, edit.c `start_redo_ins()`).
//!
//! # Layering
//!
//! Pure data: imports `keymap`, `primitives` and `std`.

use crate::keymap::KeyEvent;
use crate::VimString;

/// Where the other end of a host selection was, from the caret, in
/// characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionEnd {
    /// The selection reached this many characters before the caret.
    Before(u32),
    /// The selection reached this many characters after the caret.
    After(u32),
}

/// The size of a host selection a key was typed over.
///
/// Vim keeps that of a Visual area to repeat an operator on it (ops.c
/// `redo_VIsual`). A replay selects as much on its own lines, from the
/// cursor forward.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionExtent {
    /// The line breaks in it.
    pub lines: u32,
    /// The characters in it, or with line breaks the column in characters
    /// its last line reached.
    pub columns: u32,
    /// `<S-End>` made it: it reaches its last line's end.
    pub to_line_end: bool,
    /// The caret was at its start.
    pub caret_first: bool,
}

/// One key of an Insert session, as replay types it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsertStroke {
    /// A key that runs again through Insert mode, or that the host types
    /// again.
    Key(KeyEvent),
    /// An edit at the caret, made again as it was: `back` and `forward`
    /// characters deleted before and after the caret, `text` inserted
    /// there, and the caret left `cursor` characters into `text`. A side
    /// without line breaks stays on the caret's line. One with them goes
    /// over as many, then takes its characters on the line it reaches.
    Edit {
        /// Characters deleted before the caret, those at the end of the
        /// first line with `back_lines`.
        back: u32,
        /// Line breaks deleted before the caret.
        back_lines: u32,
        /// Characters deleted after the caret, those at the start of the
        /// last line with `forward_lines`.
        forward: u32,
        /// Line breaks deleted after the caret.
        forward_lines: u32,
        /// Text inserted at the caret.
        text: VimString,
        /// Where the caret ends, in characters from the start of `text`.
        cursor: u32,
    },
    /// A key typed over a host selection: the selection is deleted, then
    /// `key` runs. `<BS>` and `<Del>` only delete it.
    Selected {
        /// The size of the selection.
        extent: SelectionExtent,
        /// The key typed over it.
        key: KeyEvent,
        /// The host's edit reached beyond the selection (`<Tab>` indenting
        /// the lines it covers): the selection is not deleted.
        beyond: bool,
    },
}

/// The record of the Insert session in progress.
///
/// It is `Recording` from the insert command on. A caret move without
/// `<C-g>U`, a host undo or an edit away from the caret closes it: what it
/// holds becomes the last change, and the next change starts a new record
/// with `i` as its command, as Vim's `start_arrow()` and `stop_arrow()` do
/// (edit.c).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InsertRecord {
    strokes: Vec<InsertStroke>,
    /// The record was stored at a caret move; the next change restarts it.
    closed: bool,
    /// Keys of an Insert command still being typed (`<C-v>`, `<C-k>a`,
    /// `<C-g>U`), recorded with the key that completes it.
    pending: Vec<KeyEvent>,
}

impl InsertRecord {
    /// The strokes recorded so far.
    #[inline]
    #[must_use]
    pub fn strokes(&self) -> &[InsertStroke] {
        &self.strokes
    }

    /// Whether a caret move closed the record and the next change restarts
    /// it.
    #[inline]
    #[must_use]
    pub const fn is_closed(&self) -> bool {
        self.closed
    }

    /// The keys held for an Insert command still being typed.
    #[inline]
    #[must_use]
    pub fn held(&self) -> &[KeyEvent] {
        &self.pending
    }

    /// Hold a key of an Insert command that needs more keys.
    #[inline]
    pub fn hold(&mut self, key: KeyEvent) {
        self.pending.push(key);
    }

    /// Drop the held keys of a command that did nothing.
    #[inline]
    pub fn drop_held(&mut self) {
        self.pending.clear();
    }

    /// Record `key` with the keys held before it.
    pub fn push_key(&mut self, key: KeyEvent) {
        self.strokes
            .extend(self.pending.drain(..).map(InsertStroke::Key));
        self.strokes.push(InsertStroke::Key(key));
    }

    /// Record a stroke that is not a key the engine ran; held keys are
    /// dropped.
    pub fn push(&mut self, stroke: InsertStroke) {
        self.pending.clear();
        self.strokes.push(stroke);
    }

    /// Close the record at a caret move and give its strokes, to be stored
    /// as the last change. `None` when it was closed already.
    pub fn close(&mut self) -> Option<Vec<InsertStroke>> {
        self.pending.clear();
        if self.closed {
            return None;
        }
        self.closed = true;
        Some(std::mem::take(&mut self.strokes))
    }

    /// Start recording again after a close. `true` when the record was
    /// closed: the caller makes `i` the command `.` repeats.
    pub const fn reopen(&mut self) -> bool {
        std::mem::replace(&mut self.closed, false)
    }

    /// Take the strokes at the end of the session. `None` when a caret move
    /// closed the record and nothing changed after it.
    pub fn finish(&mut self) -> Option<Vec<InsertStroke>> {
        self.pending.clear();
        if self.closed {
            None
        } else {
            Some(std::mem::take(&mut self.strokes))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_keys_join_the_key_that_completes_them() {
        let mut record = InsertRecord::default();
        record.hold(KeyEvent::ctrl('v'));
        record.push_key(KeyEvent::char('x'));
        assert_eq!(
            record.strokes(),
            &[
                InsertStroke::Key(KeyEvent::ctrl('v')),
                InsertStroke::Key(KeyEvent::char('x'))
            ]
        );
    }

    #[test]
    fn a_closed_record_restarts_once() {
        let mut record = InsertRecord::default();
        record.push_key(KeyEvent::char('a'));
        assert_eq!(record.close().map(|s| s.len()), Some(1));
        assert_eq!(record.close(), None);
        assert_eq!(record.finish(), None);
        assert!(record.reopen());
        assert!(!record.reopen());
        record.push_key(KeyEvent::char('b'));
        assert_eq!(record.finish().map(|s| s.len()), Some(1));
    }
}
