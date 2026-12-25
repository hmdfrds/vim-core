//! Edits the host typed itself in Insert mode, reconciled as if the engine
//! had typed them.

use super::recording::HostRecord;
use super::text_move::LineEdge;
use super::{Response, VimEngine};
use crate::document::Document;
use crate::effects::Effect;
use crate::execution::{ExternalEdit, ExternalEditKind};
use crate::keymap::{Key, KeyEvent, Modifiers};
use crate::primitives::{Mode, Offset, Range};
use crate::state::{InsertState, InsertStroke, SelectionExtent};

/// A host edit inside the Insert session, in pre-edit byte offsets.
pub(super) struct SessionEdit<'a> {
    pub offset: usize,
    pub old_len: usize,
    pub inserted: &'a str,
    pub caret_after: usize,
    /// The key the host typed, for a typed edit.
    pub key: Option<KeyEvent>,
}

impl SessionEdit<'_> {
    /// The whitespace after an inserted line break is autoindent, which `.`
    /// computes again, when the host typed `<CR>`.
    fn newline_indents(&self) -> bool {
        self.key.is_some_and(|k| k.key() == Key::Enter)
    }

    /// Where in the session text mark `.` goes for a key the engine marks
    /// apart from Vim's batched typing (`insertchar()`): the last space of
    /// an expanded `<Tab>`, the deleted character of `<BS>`.
    fn mark_dot(&self, rel: usize) -> Option<usize> {
        match self.key?.key() {
            Key::Tab if !self.inserted.is_empty() && self.inserted.bytes().all(|b| b == b' ') => {
                Some(rel + self.inserted.len() - 1)
            }
            Key::Backspace if self.old_len > 0 && self.inserted.is_empty() => Some(rel),
            _ => None,
        }
    }
}

impl VimEngine {
    /// Reconcile an edit the host made for `key` in Insert mode.
    ///
    /// The host typed `key` itself (`NativeInsert`) and reports the edit it
    /// made with the caret it left. The engine does not run the key: it
    /// updates marks, the change list, the undo group and the Insert session
    /// as if it had typed it. `.` and a macro being recorded keep `key`,
    /// which the host is asked to type again
    /// ([`HostTypeRequest::Key`](crate::execution::HostTypeRequest::Key)),
    /// also when Insert mode does not act on it (`<C-BS>`, a line command).
    /// They keep the edit when it is not what typing `key` makes, as an
    /// accepted completion is not. The edit's kind is taken as
    /// [`ExternalEditKind::Typed`].
    ///
    /// Outside a single-cursor Insert session (Replace, Visual-block insert,
    /// several cursors) the edit is applied like any other external edit.
    pub fn reconcile_typed_edit(&mut self, edit: ExternalEdit, key: KeyEvent) -> Response {
        let edit = ExternalEdit {
            kind: ExternalEditKind::Typed,
            ..edit
        };
        debug!(target: "vim::engine::external", "typed edit for {key:?}");
        self.typeahead.insert_opened_by_replay = false;
        let mut recorded = Response::consumed_empty();
        if !self.typed_edit_reaches_session() {
            let mut response = self.apply_external_edit(edit.clone());
            self.record_host_key(key, &edit, HostRecord::Key, &mut recorded);
            response.effects.extend(recorded.effects);
            return response;
        }
        self.record_host_key(key, &edit, HostRecord::Typed, &mut recorded);
        self.host_prefix_takes_edit(&edit, key);
        let mut response = self.apply_typed_edit(&edit, Some(key), true, true, None);
        response.effects.extend(recorded.effects);
        response
    }

    /// Reconcile an edit the host made for `key` typed over a selection.
    ///
    /// As [`Self::reconcile_typed_edit`], with `edit` deleting the selection
    /// from the caret to its other end. For an edit that reaches beyond the
    /// selection, use [`Self::reconcile_edit_over_selection`].
    pub fn reconcile_selected_edit(&mut self, edit: ExternalEdit, key: KeyEvent) -> Response {
        let selection = edit.deleted;
        self.reconcile_edit_over_selection(edit, key, selection)
    }

    /// Reconcile an edit the host made for `key` typed over `selection`,
    /// in pre-edit byte offsets, one end of it where the Insert left the
    /// caret.
    ///
    /// As [`Self::reconcile_selected_edit`], for an edit that need not
    /// be the selection replaced: `<Tab>` or `<S-Tab>` indenting or
    /// dedenting the lines the selection covers. A replay selects on its own
    /// lines and asks the host to type `key` there: a selection inside a
    /// line stays inside the line, one over line breaks takes as many. A
    /// macro selects in the live direction, to the edge of the line after
    /// `<S-Home>` or `<S-End>` (reported with
    /// [`apply_host_cursor`](Self::apply_host_cursor)); `.` selects forward
    /// from the cursor. A macro's selection over line breaks never turns
    /// back: where no line is left in the live direction it ends at the
    /// cursor, or further on that line. Vim swaps the ends of an area whose
    /// end comes before its start and takes the text between them.
    ///
    /// When the engine types the key instead, `<Tab>` and `<S-Tab>` shift
    /// the lines that selection covers as `>` and `<` do, unless the host's
    /// `<Tab>` replaced the selection with blanks; `<BS>` and `<Del>` delete
    /// the selection; a key whose edit reached beyond the selection, or that
    /// Insert mode does not act on, stops the replay with a message; any
    /// other key deletes the selection and is typed. Where nothing can be
    /// selected the key is typed, but `<BS>` and `<Del>` delete nothing.
    pub fn reconcile_edit_over_selection(
        &mut self,
        edit: ExternalEdit,
        key: KeyEvent,
        selection: Range,
    ) -> Response {
        let edit = ExternalEdit {
            kind: ExternalEditKind::Typed,
            ..edit
        };
        if self.resolve_host_prefix_by_edit(edit.deleted, &edit.inserted) {
            self.typeahead.retract_clean = None;
        }
        let mut recorded = Response::consumed_empty();
        if !self.typed_edit_reaches_session() {
            let mut response = self.apply_external_edit(edit.clone());
            self.record_host_key(key, &edit, HostRecord::Key, &mut recorded);
            response.effects.extend(recorded.effects);
            return response;
        }
        let caret = self.state.insert_state().and_then(session_caret);
        let start = selection.start().get();
        let extent = self.shadow.as_ref().map(|shadow| {
            let end = selection.end().get().min(shadow.text().len());
            SelectionExtent::of(
                shadow.text(),
                start.min(end),
                end,
                caret == Some(end) && self.shift_edge_at(end) == Some(LineEdge::End),
                caret == Some(start),
            )
        });
        // An indent may report an edit inside the selection (a minimal diff,
        // or whole lines selected): only a Tab that replaced the selection
        // with blanks typed over it.
        let indent_key = key.key() == Key::Tab && (key.modifiers() & !Modifiers::SHIFT).is_empty();
        let replaced = edit.deleted == selection
            && !edit.inserted.is_empty()
            && edit.inserted.chars().all(|c| c == ' ' || c == '\t');
        let beyond = edit.deleted.start() < selection.start()
            || selection.end() < edit.deleted.end()
            || (indent_key && (key.modifiers().contains(Modifiers::SHIFT) || !replaced));
        self.record_host_key(
            key,
            &edit,
            HostRecord::Selected(selection, beyond),
            &mut recorded,
        );
        self.typeahead.stroke_note = extent.map(|extent| InsertStroke::Selected {
            extent,
            key,
            beyond,
        });
        let mut response = self.apply_typed_edit(&edit, Some(key), true, true, None);
        response.effects.extend(recorded.effects);
        response
    }

    /// Whether a typed edit can be applied as engine typing: a single-cursor
    /// Insert session with an open undo group and a shadow to diff against.
    pub(super) fn typed_edit_reaches_session(&self) -> bool {
        self.state.mode() == Mode::Insert
            && self.shadow.is_some()
            && !self.state.multi_cursor().is_active()
            && self.state.undo_tree().has_pending_group()
            && self
                .state
                .insert_state()
                .is_some_and(|is| is.block_insert().is_none() && is.entry_offset().is_some())
    }

    /// Apply an edit at the caret as engine typing. `host_applied` when
    /// the host made it already: the engine does not emit it, and records it
    /// when `record`. `doc` is the text the key ran on, when the engine
    /// made the edit: in a shadow replay that is the fork's, not the copy
    /// of the host's text, which the edit leaves alone there.
    pub(super) fn apply_typed_edit(
        &mut self,
        edit: &ExternalEdit,
        key: Option<KeyEvent>,
        host_applied: bool,
        record: bool,
        doc: Option<&str>,
    ) -> Response {
        self.selection_before_edit = None;
        self.state.clear_transient();
        let pre = match (doc, self.shadow.as_ref()) {
            (Some(text), _) => text,
            (None, Some(shadow)) => shadow.text(),
            (None, None) => return Response::ignored(),
        };
        let offset = edit.deleted.start().get().min(pre.len());
        let old_len = edit.deleted.len().min(pre.len() - offset);
        let inserted = edit.inserted.as_str();
        let caret_after = edit.caret_after;
        let selected = self.typeahead.stroke_note.take();
        let retype = if key.is_some_and(|k| self.host_would_type(k)) {
            super::insert_redo::Retype::Host(self.options.auto_pairs())
        } else {
            super::insert_redo::Retype::Engine(self.options.auto_pairs())
        };
        let stroke = (host_applied && record).then(|| {
            if let Some(stroke) = selected {
                return (stroke, true);
            }
            let caret = self.state.insert_state().and_then(session_caret);
            match key {
                Some(key) => super::insert_redo::typed_key_stroke(key, pre, caret, edit, retype),
                None => super::insert_redo::edit_stroke(
                    pre,
                    caret,
                    offset,
                    old_len,
                    inserted,
                    caret_after.get(),
                ),
            }
        });
        if let Some((_, false)) = stroke {
            super::insert_redo::close_insert_record(&mut self.state);
        }

        // The engine's own typing path: marks, change list and undo extents
        // follow the effect, and curswant the caret.
        let range = Range::new(Offset::new(offset), Offset::new(offset + old_len));
        let mutation = match (old_len, inserted.is_empty()) {
            (0, true) => None,
            (0, false) => Some(Effect::Insert {
                offset: Offset::new(offset),
                text: inserted.into(),
            }),
            (_, true) => Some(Effect::Delete { range }),
            (_, false) => Some(Effect::Replace {
                range,
                text: inserted.into(),
            }),
        };
        let mutated = mutation.is_some();
        if mutated {
            Self::restart_record_after_arrow(
                &mut self.state,
                crate::mode::InsertMode::Insert,
                pre,
                caret_before_edit(offset, old_len, key),
            );
        }
        let mut response = Response::consumed_empty();
        response.effects.extend(mutation);
        response.effects.push(Effect::SetCursor {
            offset: caret_after,
        });
        super::super::effect_processor::process_effects_with_text(
            &mut self.state,
            &mut self.parser,
            false,
            &mut response,
            Some(pre),
            None,
            self.options.tabstop(),
            self.options.undo_auto_group_ms(),
            self.resolved_options.cursor_shape_overrides(),
        );
        super::mode_dispatch::correct_sticky_column_for_mutations(
            pre,
            caret_after,
            &mut response,
            &mut self.state,
            self.options.tabstop(),
        );
        if host_applied {
            response.effects.retain(|e| {
                !matches!(
                    e,
                    Effect::Insert { .. }
                        | Effect::Delete { .. }
                        | Effect::Replace { .. }
                        | Effect::SetCursor { .. }
                )
            });
        }
        if let Some((stroke, _)) = stroke {
            if let Some(sink) = super::host_prefix::stroke_sink(&mut self.typeahead.host_prefix) {
                sink.push(stroke);
            } else {
                super::insert_redo::record_insert_stroke(&mut self.state, &mut self.parser, stroke);
            }
        }

        if mutated {
            if let Some(is) = self.state.insert_state_mut() {
                let did_ai = typed_did_ai(
                    is.did_ai(),
                    pre,
                    offset,
                    old_len,
                    inserted,
                    caret_after.get(),
                    key,
                );
                is.set_did_ai(did_ai);
            }
        }

        let changeset = crate::primitives::changeset::ChangeSet::from_edit_len(
            pre.len(),
            offset,
            old_len,
            inserted.len(),
        );
        let remapped = self
            .state
            .multi_cursor()
            .selections()
            .map_through_batched_directed(&changeset);
        self.state.multi_cursor_mut().set_selections(remapped);

        let session_edit = SessionEdit {
            offset,
            old_len,
            inserted,
            caret_after: caret_after.get(),
            key,
        };
        let tabstop = self.resolved_options.tabstop();
        if !reconcile_session_text(&mut self.state, pre, &session_edit, tabstop) {
            // An edit reaching before the session start, as a backspace past
            // the insert start: the entry moves with the text before it.
            if let Some(is) = self.state.insert_state_mut() {
                let entry = is.entry_offset().map_or(0, Offset::get);
                if offset + old_len <= entry {
                    let delta = crate::primitives::byte_delta::delta(inserted.len(), old_len);
                    is.set_entry_offset(Offset::new(entry.saturating_add_signed(delta)));
                }
                is.set_insert_start_cursor(caret_after);
            }
        }

        if self.fork_active {
            return response;
        }
        if mutated {
            self.shadow_generation = None;
        }
        // An edit the engine made reaches the copy with the response's
        // effects, at the end of `process`.
        if let Some(shadow) = self.shadow.as_mut().filter(|_| host_applied) {
            match (old_len, inserted.is_empty()) {
                (0, true) => {}
                (0, false) => shadow.apply_insert(offset, inserted),
                (_, true) => shadow.apply_delete(offset, offset + old_len),
                (_, false) => shadow.apply_replace(offset, offset + old_len, inserted),
            }
        }
        response
    }
}

/// Vim's `did_ai` after the host typed `key` as an edit at `offset` that
/// replaced `old_len` bytes of `pre` with `inserted`, as engine typing sets
/// it: a line break that leaves only blanks before the caret on its line
/// sets it, a backspace keeps it unless it leaves the cursor in the first
/// two columns (edit.c `ins_bs()`), and anything else ends it
/// (`insertchar()`). The caret's line, not the last one, counts: a host
/// that splits a pair leaves the closer on a line after the caret.
fn typed_did_ai(
    did_ai: bool,
    pre: &str,
    offset: usize,
    old_len: usize,
    inserted: &str,
    caret_after: usize,
    key: Option<KeyEvent>,
) -> bool {
    match key.map(|k| k.key()) {
        Some(Key::Enter) => {
            let upto = caret_after
                .checked_sub(offset)
                .and_then(|n| inserted.get(..n))
                .unwrap_or(inserted);
            upto.rsplit_once('\n').is_some_and(|(_, indent)| {
                !indent.is_empty() && indent.bytes().all(|b| b == b' ' || b == b'\t')
            })
        }
        Some(Key::Backspace) if inserted.is_empty() => {
            let line_start = crate::commands::helpers::line_start_for_offset(pre, offset);
            did_ai && offset - line_start > 1 && old_len > 0
        }
        _ => false,
    }
}

/// Apply a host edit to the session text around the cursor (the text before
/// it, then the trailing text) and split it again at the caret the host
/// left. The session text sits at the cursor the last insert command or
/// typed edit left, not at the insert start, which engine edits before it
/// (`<C-t>`) do not move. An edit away from that text means the caret moved
/// unreported: the session starts again at the edit, as after an arrow key
/// (Vim's `stop_arrow()`, edit.c). `false` when the edit reaches from before
/// the session text into it; the caller adjusts the entry instead.
pub(super) fn reconcile_session_text(
    state: &mut crate::state::VimState,
    pre_text: &str,
    edit: &SessionEdit<'_>,
    tabstop: usize,
) -> bool {
    let Some(is) = state.insert_state_mut() else {
        return false;
    };
    let Some(entry) = is.entry_offset().map(Offset::get) else {
        return false;
    };
    let anchor = session_cursor(is, entry);
    resync_session_text(is, pre_text, anchor);
    let mut start = anchor.saturating_sub(is.accumulated_text().len());
    let region_len = is.accumulated_text().len() + is.trailing_text().len();
    let edit_end = edit.offset + edit.old_len;
    if edit.offset > start + region_len || edit_end < start {
        is.reset_accumulated_text();
        is.set_entry_offset(Offset::new(edit.offset));
        is.set_insert_start(crate::commands::insert::wrap::insert_start_at(
            pre_text,
            edit.offset,
            tabstop,
            None,
        ));
        start = edit.offset;
    } else if edit.offset < start {
        return false;
    }

    let mut region = crate::VimString::with_capacity(region_len + edit.inserted.len());
    region.push_str(is.accumulated_text());
    region.push_str(is.trailing_text());
    let breaks = session_breaks(is);
    let rel = edit.offset - start;
    // Deleted text past the session is not repeatable, as a typed <Del>.
    let rel_end = (rel + edit.old_len).min(region.len());
    if !region.is_char_boundary(rel) || !region.is_char_boundary(rel_end) {
        return false;
    }
    if rel == rel_end && edit.inserted.is_empty() {
        // A caret the key moved inside the session text, as over a closer
        // the host inserted, splits it there.
        let split = edit.caret_after.checked_sub(start).filter(|&split| {
            split <= region.len()
                && region.is_char_boundary(split)
                && split != is.accumulated_text().len()
        });
        if let Some(split) = split {
            let dot = is.mark_dot_override_pos();
            let (before, after): (Vec<_>, Vec<_>) =
                breaks.into_iter().partition(|&(at, _)| at < split);
            is.set_session_text(
                (
                    &region[..split],
                    before.into_iter().map(|(_, len)| len).collect(),
                ),
                (
                    &region[split..],
                    after.into_iter().map(|(_, len)| len).collect(),
                ),
            );
            if let Some(dot) = dot.filter(|&dot| dot <= split) {
                is.set_mark_dot_override(dot);
            }
        }
        is.set_insert_start_cursor(Offset::new(edit.caret_after));
        return true;
    }
    region.replace_range(rel..rel_end, edit.inserted);
    let breaks = splice_breaks(&region, &breaks, rel, rel_end, edit);

    let mut split = edit.caret_after.saturating_sub(start).min(region.len());
    while !region.is_char_boundary(split) {
        split -= 1;
    }
    if is.insert_start().is_none() {
        is.set_insert_start(crate::commands::insert::wrap::insert_start_at(
            pre_text, entry, tabstop, None,
        ));
    }
    let (before, after): (Vec<_>, Vec<_>) = breaks.into_iter().partition(|&(at, _)| at < split);
    is.set_session_text(
        (
            &region[..split],
            before.into_iter().map(|(_, len)| len).collect(),
        ),
        (
            &region[split..],
            after.into_iter().map(|(_, len)| len).collect(),
        ),
    );
    if let Some(dot) = edit.mark_dot(rel).filter(|&dot| dot <= split) {
        is.set_mark_dot_override(dot);
    }
    is.set_insert_start_cursor(Offset::new(edit.caret_after));
    true
}

/// The caret before an edit at `offset` that deleted `old_len` bytes: at
/// the end of the deleted text, except for `<Del>`.
pub(super) fn caret_before_edit(offset: usize, old_len: usize, key: Option<KeyEvent>) -> usize {
    if key.is_some_and(|k| k.key() == Key::Delete) {
        offset
    } else {
        offset + old_len
    }
}

/// Where the engine has the caret of the session, when it has one.
pub(super) fn session_caret(is: &InsertState) -> Option<usize> {
    is.entry_offset()
        .map(|entry| session_cursor(is, entry.get()))
}

/// Where the engine has the cursor of the session: where the last insert
/// command or typed edit left it.
pub(super) fn session_cursor(is: &InsertState, entry: usize) -> usize {
    is.insert_start_cursor()
        .map_or_else(|| entry + is.accumulated_text().len(), Offset::get)
}

/// Bring the session text back in line with the document `text` when an
/// engine edit (`<C-u>`, `<C-w>`, `<Del>`, a format) changed it without
/// updating it. The session text must sit right before and after `cursor`;
/// when the text before does not, the text from the entry to `cursor` is
/// what this session typed, and with the cursor before the entry, the
/// session starts again at the cursor.
pub(super) fn resync_session_text(is: &mut InsertState, text: &str, cursor: usize) {
    let acc_len = is.accumulated_text().len();
    let before_ok = cursor
        .checked_sub(acc_len)
        .is_some_and(|st| text.get(st..cursor) == Some(is.accumulated_text()));
    let after_ok = text.get(cursor..cursor + is.trailing_text().len()) == Some(is.trailing_text());
    if before_ok {
        if !after_ok {
            is.clear_trailing_text();
        }
        return;
    }
    let entry = is.entry_offset().map_or(cursor, Offset::get);
    match text.get(entry..cursor) {
        Some(typed) if entry <= cursor => {
            let lens = vec![0; typed.matches('\n').count()];
            let typed = crate::VimString::from(typed);
            is.set_session_text((&typed, lens), ("", Vec::new()));
        }
        _ => {
            is.reset_accumulated_text();
            is.set_entry_offset(Offset::new(cursor.min(text.len())));
        }
    }
}

/// The line breaks of the session text, each as (byte in the session text,
/// autoindent length).
fn session_breaks(is: &InsertState) -> Vec<(usize, usize)> {
    let acc = is.accumulated_text();
    let with_lens = |text: &str, lens: &[usize], base: usize| -> Vec<(usize, usize)> {
        let at = text.match_indices('\n').map(|(i, _)| base + i);
        if lens.len() == text.matches('\n').count() {
            at.zip(lens.iter().copied()).collect()
        } else {
            at.map(|i| (i, 0)).collect()
        }
    };
    let mut breaks = with_lens(acc, is.newline_indent_lens(), 0);
    breaks.extend(with_lens(
        is.trailing_text(),
        is.trailing_indent_lens(),
        acc.len(),
    ));
    breaks
}

/// The line breaks of `region` after `edit` replaced `rel..rel_end` of the
/// old session text, whose breaks were `old`.
fn splice_breaks(
    region: &str,
    old: &[(usize, usize)],
    rel: usize,
    rel_end: usize,
    edit: &SessionEdit<'_>,
) -> Vec<(usize, usize)> {
    let blank_after = |at: usize| {
        region[at + 1..]
            .bytes()
            .take_while(|b| *b == b' ' || *b == b'\t')
            .count()
    };
    let shift = |at: usize| at - rel_end + rel + edit.inserted.len();
    let kept_before = old.iter().filter(|&&(at, _)| at < rel).copied();
    let typed = edit.inserted.match_indices('\n').map(|(i, _)| {
        let at = rel + i;
        let indent = if edit.newline_indents() {
            edit.inserted[i + 1..]
                .bytes()
                .take_while(|b| *b == b' ' || *b == b'\t')
                .count()
        } else {
            0
        };
        (at, indent)
    });
    let kept_after = old
        .iter()
        .filter(|&&(at, _)| at >= rel_end)
        .map(|&(at, len)| (shift(at), len));
    kept_before
        .chain(typed)
        .chain(kept_after)
        .map(|(at, len)| (at, len.min(blank_after(at))))
        .collect()
}
