//! Caret moves the host made itself, followed as Vim follows the cursor.

use super::{Response, VimEngine};
use crate::document::Document;
use crate::effects::Effect;
use crate::execution::{InputContext, Validated};
use crate::keymap::{Key, KeyEvent, Modifiers};
use crate::primitives::{Mode, Offset, SelectionShape, VirtualColumn};

/// Why the host moved its caret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum HostCursorCause {
    /// The host moved it for a key the engine let it handle: an arrow,
    /// `<Home>`, `<End>`, a page key, or a typed character that stepped over
    /// a closing bracket without inserting one. The key decides curswant as
    /// it does in Vim.
    Key(KeyEvent),
    /// A click or drag.
    Mouse,
    /// Anything else: a search or go-to-line of the host, its undo or redo,
    /// or a clamp of a caret the engine set.
    Other,
}

/// What the caret move does to curswant.
enum Curswant {
    /// Vertical moves keep it (Vim's `w_set_curswant` stays false).
    Keep,
    /// `<End>` sticks to the line end, as `$` (Vim's `MAXCOL`).
    LineEnd,
    /// The column the caret is at.
    Column,
}

impl HostCursorCause {
    const fn curswant(self) -> Curswant {
        let Self::Key(key) = self else {
            return Curswant::Column;
        };
        match key.key() {
            Key::Up | Key::Down | Key::PageUp | Key::PageDown => Curswant::Keep,
            Key::End => Curswant::LineEnd,
            _ => Curswant::Column,
        }
    }
}

impl VimEngine {
    /// Follow a caret the host moved itself to `pos`.
    ///
    /// - Normal: the cursor moves there, kept on a character as Vim keeps
    ///   it; a pending operator is cancelled.
    /// - Visual and Select: the selection extends to `pos` from its anchor,
    ///   as a motion extends it.
    /// - Insert and Replace: `<Left>` or `<Right>` after `<C-g>U`, or a typed
    ///   character stepping over the closing bracket the session typed,
    ///   keeps the session. Any other move is Vim's arrow key in Insert
    ///   mode: `.` repeats only what is typed from there, the insert starts
    ///   again there, and the undo sequence breaks (edit.c `start_arrow()`,
    ///   `stop_arrow()`).
    ///
    /// curswant follows the cause: the column of `pos`, kept by vertical
    /// keys and by `<Left>` or `<Right>` that moved nothing in Insert, the
    /// line end after `<End>`. No jumplist entry is made and
    /// pending keys stay. The returned effects move the caret only when the
    /// engine keeps it elsewhere.
    ///
    /// While a macro is recorded in Insert or Replace, a
    /// [`HostCursorCause::Key`] is recorded as typed: the caret keys Insert
    /// mode acts on (the arrows, `<Home>`, `<End>`, the page keys,
    /// `<C-Left>` and `<C-Right>`), and a character that stepped over a
    /// closing bracket. Report such a key also when it
    /// moved nothing (`<Right>` at the line end), with `pos` where the caret
    /// is: a replay elsewhere may move. Do not report a key that only moved
    /// a popup's row, or one already reported with an edit. A key with Shift,
    /// or one Insert mode does not act on (`<C-Home>`), is not recorded: the
    /// macro moves as far before the next key instead.
    pub fn apply_host_cursor<D: Document>(
        &mut self,
        pos: Offset,
        cause: HostCursorCause,
        ctx: &InputContext<'_, D, Validated>,
    ) -> Response {
        self.selection_before_edit = None;
        let text = ctx.doc().text();
        let pos = Offset::new(char_floor(text, pos.get()));
        self.resolve_host_prefix_by_caret(pos.get(), cause == HostCursorCause::Other);
        self.state.clear_transient();
        self.follow_shift_edge(text, pos.get(), cause);
        let mut recorded = Response::consumed_empty();
        let mut keeps_curswant = false;
        if self.state.mode().is_insert() || self.state.mode().is_replace() {
            if let HostCursorCause::Key(key) = cause {
                let from = self
                    .state
                    .insert_state()
                    .and_then(super::typed_edit::session_caret)
                    .map_or_else(|| pos.get(), |at| char_floor(text, at));
                // `ins_right()` and its neighbours only beep there.
                keeps_curswant = from == pos.get() && matches!(key.key(), Key::Left | Key::Right);
                self.record_host_caret_key(key, text, from, pos.get(), &mut recorded);
            } else {
                self.macro_jump_due = false;
            }
        }
        let mut effects = smallvec::SmallVec::<[Effect; 4]>::new();
        let cursor = match self.state.mode() {
            Mode::Normal | Mode::OperatorPending(_) => {
                if !self.parser.state().is_ready() {
                    self.parser.reset();
                }
                let on_char = normal_cursor(text, pos.get());
                if on_char != pos.get() {
                    effects.push(Effect::SetCursor {
                        offset: Offset::new(on_char),
                    });
                }
                Some(on_char)
            }
            Mode::Visual(visual_type) | Mode::Select(visual_type) => {
                if !self.parser.state().is_ready() {
                    self.parser.reset();
                }
                if let Some(selection) = ctx.selection() {
                    effects.push(Effect::SetSelection {
                        anchor: selection.anchor(),
                        head: pos,
                        shape: SelectionShape::from(visual_type),
                    });
                }
                Some(pos.get())
            }
            Mode::Insert | Mode::Replace | Mode::VirtualReplace => {
                self.follow_insert_caret(text, pos.get(), cause, &mut effects);
                Some(pos.get())
            }
            _ => None,
        };
        let Some(cursor) = cursor else {
            return Response::ignored();
        };
        let column =
            match cause.curswant() {
                _ if keeps_curswant => self.state.sticky_column(),
                Curswant::Keep => self.state.sticky_column(),
                Curswant::LineEnd => Some(VirtualColumn::END_OF_LINE),
                Curswant::Column => Some(VirtualColumn::new(
                    crate::commands::helpers::curswant_of(text, cursor, self.options.tabstop()),
                )),
            };
        effects.push(Effect::SetStickyColumn { column });
        if !self.state.multi_cursor().is_active() && !self.state.mode().is_visual_or_select() {
            self.sync_primary_cursor(cursor);
        }

        let mut response = Response::consumed_empty();
        response.effects = effects;
        super::super::effect_processor::process_effects_with_text(
            &mut self.state,
            &mut self.parser,
            false,
            &mut response,
            Some(text),
            self.options.undolevels(),
            self.options.tabstop(),
            self.options.undo_auto_group_ms(),
            self.resolved_options.cursor_shape_overrides(),
        );
        response.effects.append(&mut recorded.effects);
        response
    }

    /// Note the line edge `<S-Home>` or `<S-End>` left the caret at. An
    /// arrow that only drops the selection there keeps it.
    fn follow_shift_edge(&mut self, text: &str, pos: usize, cause: HostCursorCause) {
        let HostCursorCause::Key(key) = cause else {
            self.shift_edge = None;
            return;
        };
        let edge = match key.key() {
            Key::Home | Key::End if key.modifiers() == Modifiers::SHIFT => {
                super::text_move::LineEdge::reached(text, pos, key.key() == Key::Home)
            }
            Key::Left | Key::Right if key.modifiers().is_empty() => self.shift_edge_at(pos),
            _ => None,
        };
        self.shift_edge = edge.map(|edge| (pos, edge));
    }

    /// The line edge a Shift key left the caret at, when that is `at`.
    pub(super) fn shift_edge_at(&self, at: usize) -> Option<super::text_move::LineEdge> {
        self.shift_edge
            .filter(|&(pos, _)| pos == at)
            .map(|(_, edge)| edge)
    }

    /// A macro entry that only moves the caret to `pos` in Insert mode: the
    /// move of a host's keys, made as an arrow key makes one.
    pub(super) fn replay_caret_jump<D: Document>(
        &mut self,
        pos: usize,
        ctx: &InputContext<'_, D, Validated>,
    ) -> Response {
        let offset = Offset::new(pos);
        let mut response = self.apply_host_cursor(offset, HostCursorCause::Other, ctx);
        if self.state.undo_tree().is_merging() {
            response.effects.retain(|e| {
                !matches!(
                    e,
                    Effect::BeginUndoGroup { .. } | Effect::EndUndoGroup { .. }
                )
            });
        }
        response.effects.insert(0, Effect::SetCursor { offset });
        response
    }

    /// The Insert and Replace rows of [`Self::apply_host_cursor`].
    fn follow_insert_caret(
        &mut self,
        text: &str,
        pos: usize,
        cause: HostCursorCause,
        effects: &mut smallvec::SmallVec<[Effect; 4]>,
    ) {
        let tabstop = self.resolved_options.tabstop();
        let insert = self.state.mode() == Mode::Insert;
        let Some(is) = self.state.insert_state_mut() else {
            return;
        };
        let Some(entry) = is.entry_offset().map(Offset::get) else {
            return;
        };
        let at = super::typed_edit::session_cursor(is, entry);
        if insert {
            super::typed_edit::resync_session_text(is, text, at);
        }
        if pos == at {
            if matches!(cause, HostCursorCause::Key(_)) {
                is.dont_sync_undo = false;
            }
            return;
        }
        if let HostCursorCause::Key(key) = cause {
            if insert && steps_over_closer(is, text, at, pos, key) {
                let mut before = crate::VimString::from(is.accumulated_text());
                before.push_str(&text[at..pos]);
                let before_lens = is.newline_indent_lens().to_vec();
                let after = crate::VimString::from(&is.trailing_text()[pos - at..]);
                let after_lens = is.trailing_indent_lens().to_vec();
                is.set_session_text((&before, before_lens), (&after, after_lens));
                is.set_insert_start_cursor(Offset::new(pos));
                let typed = crate::VimString::from(&text[at..pos]);
                let n = u32::try_from(typed.chars().count()).unwrap_or(u32::MAX);
                super::insert_redo::record_insert_stroke(
                    &mut self.state,
                    &mut self.parser,
                    crate::state::InsertStroke::Edit {
                        back: 0,
                        forward: n,
                        back_lines: 0,
                        forward_lines: 0,
                        text: typed,
                        cursor: n,
                    },
                );
                return;
            }
            // <C-g>U: a following move left or right keeps the session and
            // the undo sequence (edit.c `ins_left()`, `ins_right()`,
            // `ins_s_left()`, `ins_s_right()`). A typed edit at the new caret
            // then lands inside the session text.
            if std::mem::take(&mut is.dont_sync_undo) && matches!(key.key(), Key::Left | Key::Right)
            {
                super::insert_redo::record_insert_stroke(
                    &mut self.state,
                    &mut self.parser,
                    crate::state::InsertStroke::Key(key),
                );
                return;
            }
        }
        is.dont_sync_undo = false;
        self.finish_record_at_arrow();
        if let Some(is) = self.state.insert_state_mut() {
            is.reset_accumulated_text();
            is.set_arrow_used();
        }
        super::insert_redo::close_insert_record(&mut self.state);
        let Some(is) = self.state.insert_state_mut() else {
            return;
        };
        // Vim moves `Insstart` at the next change (`stop_arrow()`), so the
        // entry stays for the marks of a session that ends here; the
        // session text and formatting start at the caret.
        is.set_insert_start(crate::commands::insert::wrap::insert_start_at(
            text, pos, tabstop, None,
        ));
        is.set_insert_start_cursor(Offset::new(pos));
        effects.extend(
            crate::effects::Effects::<crate::effects::undo_state::UndoOpen>::resume_open()
                .end_undo()
                .begin_undo()
                .into_raw_closed()
                .into_inner(),
        );
    }
}

/// Whether the caret moved from `at` to `pos` by typing `key` over the
/// first character of the session's trailing text, as a host steps over a
/// closing bracket it inserted.
fn steps_over_closer(
    is: &crate::state::InsertState,
    text: &str,
    at: usize,
    pos: usize,
    key: KeyEvent,
) -> bool {
    let Key::Char(c) = key.key() else {
        return false;
    };
    !key.modifiers()
        .intersects(Modifiers::CTRL | Modifiers::ALT | Modifiers::META)
        && is.trailing_text().starts_with(c)
        && pos == at + c.len_utf8()
        && text.get(at..pos).is_some_and(|s| s.starts_with(c))
}

/// `offset` moved back to a char boundary within `text`.
fn char_floor(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// Where a Normal-mode cursor at `offset` stays: on the last character of a
/// line it is past the end of (Vim's `check_cursor_col()`).
fn normal_cursor(text: &str, offset: usize) -> usize {
    let start = crate::commands::helpers::line_start_for_offset(text, offset);
    let end = crate::commands::helpers::line_end_for_offset(text, offset);
    if offset >= end && end > start {
        crate::commands::helpers::prev_char_boundary(text, end)
    } else {
        offset
    }
}
