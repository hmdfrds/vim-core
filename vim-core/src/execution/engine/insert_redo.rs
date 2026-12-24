//! The Insert record and its replay by `.`, a count at `<Esc>`, `<C-a>` and
//! `<C-r>.` (Vim's redo buffer: getchar.c `AppendToRedobuff()`,
//! `start_redo()`, `start_redo_ins()`).

use std::num::NonZeroU32;

use super::macro_replay::{MacroEdit, MacroSelected};
use super::text_move::{extent_back, extent_forward, reach_back, reach_forward};
use super::typeahead::{TypeaheadEntry, TypeaheadFlags};
use super::{Response, VimEngine};
use crate::commands::actions::indent::shift_indent;
use crate::commands::insert::auto_pairs;
use crate::commands::operators::ShiftDirection;
use crate::document::Document;
use crate::effects::Effect;
use crate::execution::response::ResponseKind;
use crate::execution::{ExternalEdit, ExternalEditKind, HostRequestKind, InputContext, Validated};
use crate::grammar::{Command, Parser};
use crate::keymap::{Key, KeyEvent, Modifiers};
use crate::primitives::{AutoPairs, InsertEntryType, Mode, Offset, Range};
use crate::state::{InsertStroke, SelectionEnd, SelectionExtent, VimState};

/// What a replay makes instead of running a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::execution::engine) enum ReplayStroke {
    /// A stroke of an Insert record. A selection is made forward from the
    /// cursor, as Vim repeats a Visual operator (ops.c `redo_VIsual`).
    Record(InsertStroke),
    /// A macro's edit.
    MacroEdit(MacroEdit),
    /// A macro's key over a selection, made in the live direction.
    MacroSelected(MacroSelected),
    /// A key over a selection from the caret to the end given, which the
    /// host could not type.
    HandedBack(SelectionEnd, SelectedKey),
}

/// A key typed over a selection, as the Insert record keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::execution::engine) struct SelectedKey {
    pub key: KeyEvent,
    /// The live edit reached beyond the selection.
    pub beyond: bool,
    pub extent: SelectionExtent,
}

impl SelectedKey {
    pub(super) const fn stroke(self) -> InsertStroke {
        InsertStroke::Selected {
            extent: self.extent,
            key: self.key,
            beyond: self.beyond,
        }
    }

    /// Whether the key only deletes the selection, as `<BS>` and `<Del>` do.
    const fn deletes(self) -> bool {
        !self.beyond && matches!(self.key.key(), Key::Backspace | Key::Delete)
    }
}

const fn insert_like(mode: Mode) -> bool {
    mode.is_insert() || mode.is_replace()
}

/// Whether the keys held are a `<C-x>` or `<C-\>`, whose wait any key ends
/// that is then handled as usual.
pub(super) fn ends_with_the_next_key(held: &[KeyEvent]) -> bool {
    matches!(held, [k] if *k == KeyEvent::ctrl('x') || *k == KeyEvent::ctrl('\\'))
}

fn char_count(s: &str) -> u32 {
    u32::try_from(s.chars().count()).unwrap_or(u32::MAX)
}

/// Close the record at a caret move: what it holds becomes the last change
/// (edit.c `start_arrow()`).
pub(crate) fn close_insert_record(state: &mut VimState) {
    let Some(is) = state.insert_state_mut() else {
        return;
    };
    if is.is_replaying() {
        return;
    }
    if let Some(strokes) = is.record_mut().close() {
        state.store_last_insert_strokes(strokes);
    }
}

/// Record `stroke`. A closed record starts again, with `i` as the command
/// `.` repeats (edit.c `stop_arrow()`).
pub(crate) fn record_insert_stroke(
    state: &mut VimState,
    parser: &mut Parser,
    stroke: InsertStroke,
) {
    let Some(is) = state.insert_state_mut() else {
        return;
    };
    if is.is_replaying() {
        return;
    }
    let record = is.record_mut();
    if record.reopen() {
        parser.record_for_repeat(Command::InsertEntry {
            count: NonZeroU32::MIN,
            entry_type: InsertEntryType::BeforeCursor,
            register: None,
        });
    }
    match stroke {
        InsertStroke::Key(key) => record.push_key(key),
        other => record.push(other),
    }
}

/// The stroke for an edit of `pre` that replaced `old_len` bytes at `offset`
/// with `inserted` and left the caret at `caret_after`, with whether it was
/// at `caret`. An edit away from the caret deletes before where it ends.
pub(crate) fn edit_stroke(
    pre: &str,
    caret: Option<usize>,
    offset: usize,
    old_len: usize,
    inserted: &str,
    caret_after: usize,
) -> (InsertStroke, bool) {
    let end = offset.saturating_add(old_len).min(pre.len());
    let at = caret.filter(|&c| offset <= c && c <= end && pre.is_char_boundary(c));
    let from = at.unwrap_or(end);
    let (back, back_lines) = extent_back(pre.get(offset..from).unwrap_or_default());
    let (forward, forward_lines) = extent_forward(pre.get(from..end).unwrap_or_default());
    let rel = caret_after.saturating_sub(offset).min(inserted.len());
    let cursor = inserted
        .get(..rel)
        .map_or_else(|| char_count(inserted), char_count);
    (
        InsertStroke::Edit {
            back,
            back_lines,
            forward,
            forward_lines,
            text: inserted.into(),
            cursor,
        },
        at.is_some(),
    )
}

/// The stroke for a typed key that only moved the caret from `caret`, as a
/// host steps over a closing bracket: the text it passed, put back with the
/// caret on its other side.
fn caret_step(
    pre: &str,
    caret: Option<usize>,
    offset: usize,
    old_len: usize,
    inserted: &str,
    caret_after: usize,
) -> Option<InsertStroke> {
    if old_len != 0 || !inserted.is_empty() || caret != Some(offset) || caret_after == offset {
        return None;
    }
    let (from, to) = (offset.min(caret_after), offset.max(caret_after));
    // Over a line break there is no text of the replay's lines to put back.
    let passed = pre.get(from..to).filter(|s| !s.contains('\n'))?;
    let n = char_count(passed);
    let forward = caret_after > offset;
    Some(InsertStroke::Edit {
        back: if forward { 0 } else { n },
        back_lines: 0,
        forward: if forward { n } else { 0 },
        forward_lines: 0,
        text: passed.into(),
        cursor: if forward { n } else { 0 },
    })
}

/// Whether the host's `edit` for `key` is what typing that key makes, by
/// any typing rules: for a character, the character alone, after blanks
/// that replace blanks before the caret (a dedent), or before the closer
/// `pairs` (the default pairs when unset) adds for it; a deletion back from
/// the caret for `<BS>`, of the character after it for `<Del>`; blanks for
/// `<Tab>` and `<S-Tab>`. A completion accepted by the key is not, and a
/// replay makes the edit again.
pub(super) fn typing_edit(
    key: KeyEvent,
    pre: &str,
    caret: Option<usize>,
    edit: &ExternalEdit,
    pairs: Option<&AutoPairs>,
) -> bool {
    let Some(caret) = caret else {
        return false;
    };
    let offset = edit.deleted.start().get().min(pre.len());
    let end = edit.deleted.end().get().min(pre.len());
    let inserted = edit.inserted.as_str();
    let after = edit.caret_after.get();
    let blanks = |s: &str| s.chars().all(|c| c == ' ' || c == '\t');
    match key.key() {
        Key::Char(c) => {
            if offset == end && inserted.is_empty() {
                return true;
            }
            let Some((typed, tail)) = after
                .checked_sub(offset)
                .filter(|&n| inserted.is_char_boundary(n))
                .map(|n| inserted.split_at(n))
            else {
                return false;
            };
            let Some(lead) = typed.strip_suffix(c) else {
                return false;
            };
            let default_pairs = AutoPairs::default();
            let pairs = pairs.unwrap_or(&default_pairs);
            let closer = tail.is_empty()
                || pairs.pairs.iter().any(|p| {
                    let mut buf = [0u8; 4];
                    p.open == c && tail == p.close.encode_utf8(&mut buf)
                });
            let deleted = pre.get(offset..end).unwrap_or_default();
            closer
                && blanks(lead)
                && blanks(deleted)
                && (deleted.is_empty() || end == caret)
                && (lead.is_empty() || !deleted.is_empty())
        }
        Key::Backspace => inserted.is_empty() && offset < caret && caret <= end,
        // Also over a line break (edit.c `ins_del()`).
        Key::Delete => {
            inserted.is_empty()
                && offset == caret
                && pre.get(offset..end).is_some_and(|d| d.chars().count() == 1)
        }
        Key::Tab => pre.get(offset..end).is_some_and(blanks) && blanks(inserted),
        Key::Enter => enter_edit(pre, caret, edit),
        _ => false,
    }
}

/// Whether `edit`, made for a key Insert mode does not act on, put a
/// completion in at `caret`: text on its line. A replay makes that text
/// again, where it types any other such key again. A Ctrl or Alt character
/// accepts nothing (`<C-/>` adding a comment sign at the caret).
pub(super) fn accepts_text(
    key: KeyEvent,
    pre: &str,
    caret: Option<usize>,
    edit: &ExternalEdit,
) -> bool {
    let offset = edit.deleted.start().get().min(pre.len());
    let end = edit.deleted.end().get().min(pre.len());
    let inserted = edit.inserted.as_str();
    !matches!(key.key(), Key::Char(c) if c != ' ')
        && caret.is_some_and(|c| offset <= c && c <= end)
        && !inserted.trim().is_empty()
        && !inserted.contains('\n')
        && !pre.get(offset..end).unwrap_or_default().contains('\n')
}

/// Whether `edit` is what Enter makes at `caret`: a line break and an
/// indent before the caret, perhaps another line break and indent after
/// it (a closer put on a line of its own), replacing at most blanks around
/// the caret (change.c `open_line()` drops the blanks after the cursor
/// and an indent rule may drop trailing ones).
fn enter_edit(pre: &str, caret: usize, edit: &ExternalEdit) -> bool {
    let offset = edit.deleted.start().get().min(pre.len());
    let end = edit.deleted.end().get().min(pre.len());
    let inserted = edit.inserted.as_str();
    let blanks = |s: &str| s.chars().all(|c| c == ' ' || c == '\t');
    let broken = |s: &str| s.strip_prefix('\n').is_some_and(blanks);
    let Some((typed, tail)) = edit
        .caret_after
        .get()
        .checked_sub(offset)
        .filter(|&n| inserted.is_char_boundary(n))
        .map(|n| inserted.split_at(n))
    else {
        return false;
    };
    offset <= caret
        && caret <= end
        && pre.get(offset..end).is_some_and(blanks)
        && broken(typed)
        && (tail.is_empty() || broken(tail))
}

/// How a replay types a key the host typed live.
#[derive(Clone, Copy)]
pub(crate) enum Retype<'a> {
    /// The host is asked to type it again; the engine's auto-pairs, for
    /// the closers typing a key may add.
    Host(Option<&'a AutoPairs>),
    /// The engine types it, with these auto-pairs.
    Engine(Option<&'a AutoPairs>),
}

/// The stroke for `key` the host typed: the key, when a replay typing it
/// again makes this edit (the host types it, or the engine's own typing of
/// it makes the edit) or Insert mode does not act on it, else the edit.
pub(crate) fn typed_key_stroke(
    key: KeyEvent,
    pre: &str,
    caret: Option<usize>,
    edit: &ExternalEdit,
    retype: Retype<'_>,
) -> (InsertStroke, bool) {
    if !super::key_claim::insert_acts(&key) && !accepts_text(key, pre, caret, edit) {
        return (InsertStroke::Key(key), true);
    }
    let offset = edit.deleted.start().get().min(pre.len());
    let old_len = edit.deleted.len().min(pre.len() - offset);
    let inserted = edit.inserted.as_str();
    let after = edit.caret_after.get();
    let (stroke, at) = match caret_step(pre, caret, offset, old_len, inserted, after) {
        Some(step) => (step, true),
        None => edit_stroke(pre, caret, offset, old_len, inserted, after),
    };
    let typed_at_end = old_len == 0 && caret == Some(offset) && after == offset + inserted.len();
    let blank = |s: &str| !s.is_empty() && s.chars().all(|c| c == ' ' || c == '\t');
    let plain = key.modifiers() & !Modifiers::SHIFT == Modifiers::NONE;
    let paired = |result: Option<crate::commands::CommandResult>| {
        result.map(|r| r.effects.as_slice() == edit_effects(offset, old_len, inserted, after))
    };
    let pairs = match retype {
        Retype::Host(pairs) if at && plain && typing_edit(key, pre, caret, edit, pairs) => {
            return (InsertStroke::Key(key), true);
        }
        Retype::Host(_) => None,
        Retype::Engine(pairs) => pairs,
    };
    let engine_like = match key.key() {
        _ if !at || !plain => false,
        Key::Char(c) => pairs
            .zip(caret)
            .and_then(|(p, at)| paired(auto_pairs::auto_pair_hook(pre, Offset::new(at), c, p)))
            .unwrap_or_else(|| {
                typed_at_end && {
                    let mut buf = [0u8; 4];
                    inserted == c.encode_utf8(&mut buf)
                }
            }),
        Key::Enter => caret.is_some_and(|c| enter_edit(pre, c, edit)),
        Key::Tab => typed_at_end && blank(inserted),
        Key::Backspace => pairs
            .zip(caret)
            .and_then(|(p, at)| paired(auto_pairs::auto_pair_backspace(pre, Offset::new(at), p)))
            .unwrap_or_else(|| {
                inserted.is_empty() && old_len > 0 && caret == Some(offset + old_len)
            }),
        Key::Delete => {
            inserted.is_empty()
                && caret == Some(offset)
                && pre
                    .get(offset..offset + old_len)
                    .is_some_and(|d| d.chars().count() == 1)
        }
        _ => false,
    };
    if engine_like {
        (InsertStroke::Key(key), true)
    } else {
        (stroke, at)
    }
}

/// The effects the engine's typing makes for an edit that replaced
/// `old_len` bytes at `offset` with `inserted` and left the caret at
/// `caret_after`.
fn edit_effects(offset: usize, old_len: usize, inserted: &str, caret_after: usize) -> Vec<Effect> {
    let range = Range::new(Offset::new(offset), Offset::new(offset + old_len));
    let mut effects = Vec::with_capacity(2);
    match (old_len, inserted.is_empty()) {
        (0, true) => {}
        (0, false) => effects.push(Effect::Insert {
            offset: Offset::new(offset),
            text: inserted.into(),
        }),
        (_, true) => effects.push(Effect::Delete { range }),
        (_, false) => effects.push(Effect::Replace {
            range,
            text: inserted.into(),
        }),
    }
    effects.push(Effect::SetCursor {
        offset: Offset::new(caret_after),
    });
    effects
}

/// The stroke for the edit `effects` make to `pre` at `caret`, when they
/// make one edit there.
fn effects_stroke(pre: &str, caret: usize, effects: &[Effect]) -> Option<InsertStroke> {
    let post = super::edited_text::EditedText::new(pre, effects, false)?;
    let caret_after = effects.iter().rev().find_map(|e| match e {
        Effect::SetCursor { offset } => Some(offset.get()),
        _ => None,
    })?;
    let caret = caret.min(pre.len());
    let mut p = pre
        .bytes()
        .zip(post.bytes())
        .take_while(|(a, b)| a == b)
        .count()
        .min(caret);
    while !pre.is_char_boundary(p) {
        p -= 1;
    }
    let mut s = pre
        .bytes()
        .rev()
        .zip(post.bytes().rev())
        .take_while(|(a, b)| a == b)
        .count()
        .min(pre.len() - caret)
        .min(post.len() - p);
    while !pre.is_char_boundary(pre.len() - s) || !post.is_char_boundary(post.len() - s) {
        s -= 1;
    }
    let inserted = post.slice(p, post.len() - s)?;
    let (stroke, at) = edit_stroke(
        pre,
        Some(caret),
        p,
        pre.len() - s - p,
        &inserted,
        caret_after,
    );
    at.then_some(stroke)
}

/// Byte offset `n` characters before (`back`) or after `at` in `text`, on
/// any line.
fn step_chars(text: &str, at: usize, n: u32, back: bool) -> usize {
    let mut to = at;
    for _ in 0..n {
        let c = if back {
            text[..to].chars().next_back()
        } else {
            text[to..].chars().next()
        };
        let Some(c) = c else {
            break;
        };
        to = if back {
            to - c.len_utf8()
        } else {
            to + c.len_utf8()
        };
    }
    to
}

/// The lines `from..to` covers shifted one `shiftwidth` right or left, as
/// `>` and `<` lay out an indent: the span of those lines, its new text,
/// and where `moved` goes. A selection ending in a line's first column
/// leaves that line out, as an exclusive motion does (normal.c
/// `do_pending_operator()`).
fn shift_selected_lines(
    text: &str,
    from: usize,
    to: usize,
    moved: usize,
    right: bool,
    options: &crate::primitives::VimOptions,
) -> (usize, usize, String, usize) {
    let line_start = |at: usize| text[..at].rfind('\n').map_or(0, |i| i + 1);
    let last = if to > from && text[..to].ends_with('\n') {
        to - 1
    } else {
        to
    };
    let start = line_start(from);
    let end = text[last..].find('\n').map_or(text.len(), |i| last + i);
    let direction = if right {
        ShiftDirection::Right
    } else {
        ShiftDirection::Left
    };
    let mut new = String::with_capacity(end - start + 8);
    let mut caret = moved;
    let mut at = start;
    for (i, line) in text[start..end].split('\n').enumerate() {
        if i > 0 {
            new.push('\n');
        }
        let shifted = shift_indent(
            line,
            direction,
            false,
            options.shiftwidth(),
            options.tabstop(),
            options.expandtab(),
        );
        let (old_len, indent) = shifted.unwrap_or_else(|| (0, String::new()));
        if moved >= at + old_len && moved <= at + line.len() {
            caret = start + new.len() + indent.len() + (moved - at - old_len);
        } else if moved >= at && moved <= at + line.len() {
            caret = start + new.len() + (moved - at).min(indent.len());
        }
        new.push_str(&indent);
        new.push_str(&line[old_len..]);
        at += line.len() + 1;
    }
    (start, end, new, caret)
}

impl VimEngine {
    /// Make what the drained `key` stands for.
    pub(super) fn replay_drained<D: Document>(
        &mut self,
        stroke: ReplayStroke,
        key: KeyEvent,
        flags: TypeaheadFlags,
        ctx: &InputContext<'_, D, Validated>,
    ) -> Response {
        let text = ctx.doc().text();
        let mut at = ctx.cursor_offset().get().min(text.len());
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        let inserting = insert_like(self.state.mode());
        if inserting && self.fork_active {
            if let Some(response) = self.leave_fork_for_selected(&stroke, key, flags) {
                return response;
            }
        }
        match stroke {
            // A macro's edit is made in any mode, the others only in Insert
            // or Replace.
            ReplayStroke::MacroEdit(edit) => {
                let caret = edit.jump.from(text, at);
                let moved =
                    (inserting && !edit.jump.is_none()).then(|| self.replay_caret_jump(caret, ctx));
                let made = InsertStroke::Edit {
                    back: edit.back,
                    back_lines: edit.back_lines,
                    forward: edit.forward,
                    forward_lines: edit.forward_lines,
                    text: edit.text,
                    cursor: edit.cursor,
                };
                let only_moves = moved.is_some()
                    && matches!(&made, InsertStroke::Edit { back: 0, forward: 0, text, .. } if text.is_empty());
                if only_moves {
                    return moved.unwrap_or_else(Response::consumed_empty);
                }
                after_move(moved, self.replay_edit(made, flags, text, caret))
            }
            _ if !inserting => Response::consumed_empty(),
            ReplayStroke::Record(InsertStroke::Key(_)) => Response::ignored(),
            ReplayStroke::Record(edit @ InsertStroke::Edit { .. }) => {
                self.replay_edit(edit, flags, text, at)
            }
            ReplayStroke::Record(InsertStroke::Selected {
                extent,
                key,
                beyond,
            }) => {
                let end = extent.end_from(text, at);
                let (caret, other) = if extent.caret_first {
                    (at, end)
                } else {
                    (end, at)
                };
                let typed = SelectedKey {
                    key,
                    beyond,
                    extent,
                };
                self.replay_selected(typed, flags, text, caret, other)
            }
            ReplayStroke::MacroSelected(MacroSelected {
                to,
                caret_moves,
                key,
                beyond,
            }) => {
                let target = to.from(text, at);
                let (caret, other) = if caret_moves {
                    (target, at)
                } else {
                    (at, target)
                };
                let typed = SelectedKey {
                    key,
                    beyond,
                    extent: SelectionExtent::of(
                        text,
                        caret.min(other),
                        caret.max(other),
                        to.to_line_end() && caret > other,
                        caret < other,
                    ),
                };
                let moved = (caret != at).then(|| self.replay_caret_jump(caret, ctx));
                let response = self.replay_selected(typed, flags, text, caret, other);
                after_move(moved, response)
            }
            ReplayStroke::HandedBack(end, typed) => {
                let other = match end {
                    SelectionEnd::Before(n) => step_chars(text, at, n, true),
                    SelectionEnd::After(n) => step_chars(text, at, n, false),
                };
                self.replay_selected(typed, flags, text, at, other)
            }
        }
    }

    /// Queue `strokes` at the front of the typeahead, `rounds` times, with
    /// `<CR>` before each round after the first for `o`/`O` (edit.c
    /// `start_redo_ins()`), then `<Esc>` when `esc`.
    pub(super) fn push_insert_frame(
        &mut self,
        lead: &[InsertStroke],
        strokes: &[InsertStroke],
        open_line: bool,
        rounds: u32,
        esc: bool,
        redo: bool,
    ) {
        let flags = if redo {
            TypeaheadFlags::REDO
        } else {
            TypeaheadFlags::empty()
        };
        let mut entries: Vec<TypeaheadEntry> = lead
            .iter()
            .cloned()
            .map(|s| TypeaheadEntry::stroke(s, flags))
            .collect();
        for round in 0..rounds {
            if round > 0 && open_line {
                entries.push(TypeaheadEntry::stroke(
                    InsertStroke::Key(KeyEvent::enter()),
                    flags,
                ));
            }
            entries.extend(
                strokes
                    .iter()
                    .cloned()
                    .map(|s| TypeaheadEntry::stroke(s, flags)),
            );
        }
        if esc {
            entries.push(TypeaheadEntry::stroke(
                InsertStroke::Key(KeyEvent::escape()),
                flags,
            ));
        }
        self.typeahead.buffer.inject_front(entries);
    }

    /// After a `.` entered Insert: replay the last record into it.
    pub(super) fn replay_into_insert(&mut self) {
        if !insert_like(self.state.mode()) {
            return;
        }
        let Some(is) = self.state.insert_state_mut() else {
            return;
        };
        is.set_replaying();
        self.state.undo_tree_mut().restore_pending_entry_cursor();
        let strokes = self.state.last_insert_strokes().to_vec();
        self.push_insert_frame(&[], &strokes, false, 1, true, true);
    }

    /// `<Esc>` of a counted insert: type the record again for each round
    /// left (edit.c `ins_esc()`). `None` when the insert ends.
    pub(super) fn repeat_counted_insert(&mut self) -> Option<Response> {
        let is = self.state.insert_state_mut()?;
        let count = is.count().get();
        if count <= 1 {
            return None;
        }
        if is.block_insert().is_some() || is.record().is_closed() || is.arrow_pending() {
            is.set_count(NonZeroU32::MIN);
            return None;
        }
        let own = (!is.is_replaying()).then(|| is.record().strokes().to_vec());
        let strokes = own.unwrap_or_else(|| self.state.last_insert_strokes().to_vec());
        let is = self.state.insert_state()?;
        let open_line = matches!(
            is.entry_type(),
            InsertEntryType::NewLineBelow | InsertEntryType::NewLineAbove
        );
        // Each round types at the caret, before any text the session left
        // after it (an auto-closed bracket): edit.c `ins_esc()` and
        // getchar.c `start_redo_ins()`.
        let mut first = crate::VimString::from(is.accumulated_text());
        first.push_str(is.trailing_text());
        let is = self.state.insert_state_mut()?;
        is.set_first_round_text(first);
        is.set_count(NonZeroU32::MIN);
        self.state.undo_tree_mut().restore_pending_entry_cursor();
        let lead = if open_line {
            vec![InsertStroke::Key(KeyEvent::enter())]
        } else {
            Vec::new()
        };
        self.push_insert_frame(&lead, &strokes, open_line, count - 1, true, true);
        Some(Response::consumed_empty())
    }

    /// `<C-a>`, `<C-@>` and `<C-r>.`: type the last record again, recorded
    /// as typed (edit.c `stuff_inserted()`).
    pub(super) fn stuff_last_insert(&mut self, esc: bool) -> Response {
        let strokes = self.state.last_insert_strokes().to_vec();
        self.push_insert_frame(&[], &strokes, false, 1, esc, false);
        Response::consumed_empty()
    }

    /// Record what an Insert key did, after the engine ran it.
    pub(super) fn record_insert_key(
        &mut self,
        before: Mode,
        key: KeyEvent,
        response: &Response,
        pre_text: &str,
        pre_caret: usize,
    ) {
        let flags = self.typeahead.key_flags;
        let note = self.typeahead.stroke_note.take();
        if !insert_like(before)
            || flags.contains(TypeaheadFlags::REDO)
            || std::mem::take(&mut self.typeahead.skip_stroke)
        {
            return;
        }
        let mode = self.state.mode();
        let Some(is) = self.state.insert_state_mut() else {
            return;
        };
        // `<Esc>` of a counted insert stays in Insert for the rounds left; an
        // abbreviation it expanded recorded itself.
        if !insert_like(mode) || key == KeyEvent::escape() {
            is.record_mut().drop_held();
            return;
        }
        // A `<C-x>` or `<C-\>` before the key is no part of the change, nor is
        // a completion that is asked for (Vim's redo buffer has neither).
        if ends_with_the_next_key(is.record().held()) {
            is.record_mut().drop_held();
        }
        if response.kind == ResponseKind::Pending {
            let completes = response
                .host_requests
                .iter()
                .any(|r| r.kind() == HostRequestKind::RequestCompletion);
            if !completes {
                is.record_mut().hold(key);
            }
            return;
        }
        let held = is.record().held().to_vec();
        // `<C-g>U` keeps the session over the move after it (edit.c
        // `ins_left()`), which Vim records.
        let ctrl_g = KeyEvent::ctrl('g');
        if held == [ctrl_g] && key == KeyEvent::char('U') {
            is.record_mut().hold(key);
            return;
        }
        let kept_move =
            held == [ctrl_g, KeyEvent::char('U')] && matches!(key.key(), Key::Left | Key::Right);
        // A key that only moves the caret inside the session, as a
        // Replace-mode `<BS>` does, is recorded; an arrow closed the record.
        let moved = !is.record().is_closed()
            && response
                .effects
                .iter()
                .rev()
                .find_map(|e| match e {
                    Effect::SetCursor { offset } => Some(offset.get()),
                    _ => None,
                })
                .is_some_and(|after| after != pre_caret);
        let changed = kept_move
            || moved
            || mode != before
            || key.key() == Key::Insert
            || response.effects.iter().any(Effect::is_text_mutation);
        let stroke = if note.is_some() {
            note
        } else if !changed {
            None
        } else if held.first() == Some(&KeyEvent::ctrl('r'))
            && !matches!(held.get(1), Some(k) if *k == KeyEvent::ctrl('o') || *k == KeyEvent::ctrl('p'))
        {
            // Vim stuffs the register and records what it typed
            // (edit.c `ins_reg()`).
            effects_stroke(pre_text, pre_caret, &response.effects)
        } else {
            Some(InsertStroke::Key(key))
        };
        match stroke {
            Some(stroke) => record_insert_stroke(&mut self.state, &mut self.parser, stroke),
            None => {
                if let Some(is) = self.state.insert_state_mut() {
                    is.record_mut().drop_held();
                }
            }
        }
    }

    /// Make an edit again at `caret`.
    fn replay_edit(
        &mut self,
        stroke: InsertStroke,
        flags: TypeaheadFlags,
        text: &str,
        caret: usize,
    ) -> Response {
        let InsertStroke::Edit {
            back,
            back_lines,
            forward,
            forward_lines,
            text: ref inserted,
            cursor,
        } = stroke
        else {
            return Response::ignored();
        };
        let start = reach_back(text, caret, back, back_lines);
        let end = reach_forward(text, caret, forward, forward_lines);
        let caret_after = start + step_chars(inserted, 0, cursor, false);
        let response = self.replay_span(text, start, end, inserted, caret_after);
        if flags.contains(TypeaheadFlags::RETRACT) {
            self.restore_after_retract();
        }
        if insert_like(self.state.mode())
            && !flags.intersects(TypeaheadFlags::REDO | TypeaheadFlags::RETRACT)
        {
            record_insert_stroke(&mut self.state, &mut self.parser, stroke);
        }
        response
    }

    /// Type a key over the selection from `caret` to `other`, by the host
    /// when it types the key, else by the engine. With nothing selected the
    /// key is typed, unless it would only have deleted the selection: then
    /// it deletes nothing.
    fn replay_selected(
        &mut self,
        typed: SelectedKey,
        flags: TypeaheadFlags,
        text: &str,
        caret: usize,
        other: usize,
    ) -> Response {
        let kept = flags
            & (TypeaheadFlags::REDO | TypeaheadFlags::RECORDED | TypeaheadFlags::ENGINE_TYPES);
        if caret == other {
            if !typed.deletes() {
                self.typeahead
                    .buffer
                    .inject_front([TypeaheadEntry::stroke(InsertStroke::Key(typed.key), kept)]);
            }
            return Response::consumed_empty();
        }
        let (start, end) = (caret.min(other), caret.max(other));
        let selected = char_count(&text[start..end]);
        let other_end = if other < caret {
            SelectionEnd::Before(selected)
        } else {
            SelectionEnd::After(selected)
        };
        if let Some(mut response) = self.host_types_selected(other_end, typed, flags) {
            // The host selects from the caret.
            response.effects.insert(
                0,
                Effect::SetCursor {
                    offset: Offset::new(caret),
                },
            );
            return response;
        }
        let acts = super::key_claim::insert_acts(&typed.key);
        let response = if typed.beyond {
            // `<Tab>` and `<S-Tab>` shift the lines the selection covers as
            // `>` and `<` do with the current options, which is what they
            // did live; the caret stays at its end of the selection.
            let right = match typed.key.key() {
                Key::Tab if typed.key.modifiers() == Modifiers::NONE => true,
                Key::Tab if typed.key.modifiers() == Modifiers::SHIFT => false,
                _ => return self.stop_replay_for_host(flags, typed.key),
            };
            let (start, end, inserted, caret_after) =
                shift_selected_lines(text, start, end, caret, right, &self.resolved_options);
            self.replay_span(text, start, end, &inserted, caret_after)
        } else if typed.deletes() || acts {
            self.replay_span(text, start, end, "", start)
        } else {
            return self.stop_replay_for_host(flags, typed.key);
        };
        if !flags.contains(TypeaheadFlags::REDO) {
            record_insert_stroke(&mut self.state, &mut self.parser, typed.stroke());
        }
        if !typed.beyond && !typed.deletes() {
            // The stroke recorded holds the key.
            self.typeahead.buffer.inject_front([TypeaheadEntry::stroke(
                InsertStroke::Key(typed.key),
                kept | TypeaheadFlags::REDO,
            )]);
        }
        response
    }

    /// Stop the replay at a key the host typed live and the engine has no
    /// rule for.
    pub(super) fn stop_replay_for_host(
        &mut self,
        flags: TypeaheadFlags,
        key: KeyEvent,
    ) -> Response {
        let name = key.to_vim_notation();
        self.stop_replay(flags, format!("Replay stopped: {name} needs the host"))
    }

    /// Replace `start..end` of `text` with `inserted`, the caret left at
    /// `caret_after`.
    fn replay_span(
        &mut self,
        text: &str,
        start: usize,
        end: usize,
        inserted: &str,
        caret_after: usize,
    ) -> Response {
        let edit = ExternalEdit::new(
            Range::new(Offset::new(start), Offset::new(end)),
            inserted,
            Offset::new(caret_after),
            ExternalEditKind::Typed,
        );
        if self.typed_edit_reaches_session() {
            return self.apply_typed_edit(&edit, None, false, false, Some(text));
        }
        let range = edit.deleted;
        let mut response = Response::consumed_empty();
        match (range.is_empty(), inserted.is_empty()) {
            (true, true) => {}
            (true, false) => response.effects.push(Effect::Insert {
                offset: range.start(),
                text: inserted.into(),
            }),
            (false, true) => response.effects.push(Effect::Delete { range }),
            (false, false) => response.effects.push(Effect::Replace {
                range,
                text: inserted.into(),
            }),
        }
        response.effects.push(Effect::SetCursor {
            offset: Offset::new(caret_after),
        });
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
        super::mode_dispatch::correct_sticky_column_for_mutations(
            text,
            Offset::new(caret_after),
            &mut response,
            &mut self.state,
            self.options.tabstop(),
        );
        response
    }
}

/// `response` after the caret move `moved`.
fn after_move(moved: Option<Response>, mut response: Response) -> Response {
    if let Some(mut moved) = moved {
        moved.effects.append(&mut response.effects);
        response.effects = moved.effects;
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_at_the_caret_counts_characters_around_it() {
        let (stroke, at) = edit_stroke("aé|b", Some(3), 1, 3, "xy", 3);
        assert!(at);
        assert_eq!(
            stroke,
            InsertStroke::Edit {
                back: 1,
                back_lines: 0,
                forward: 1,
                forward_lines: 0,
                text: "xy".into(),
                cursor: 2
            }
        );
    }

    fn typed(pre: &str, caret: usize, from: usize, to: usize, text: &str, after: usize) -> bool {
        let edit = ExternalEdit::new(
            Range::new(Offset::new(from), Offset::new(to)),
            text,
            Offset::new(after),
            ExternalEditKind::Typed,
        );
        typing_edit(
            KeyEvent::char(text.trim().chars().last().unwrap_or(' ')),
            pre,
            Some(caret),
            &edit,
            None,
        )
    }

    #[test]
    fn a_character_with_a_closer_or_a_dedent_is_typing() {
        // The character, with the closer of its pair, after a dedent.
        assert!(typed("ab", 2, 2, 2, "x", 3));
        let edit = ExternalEdit::new(
            Range::new(Offset::new(1), Offset::new(1)),
            "()",
            Offset::new(2),
            ExternalEditKind::Typed,
        );
        assert!(typing_edit(KeyEvent::char('('), "a", Some(1), &edit, None));
        assert!(typed("\t\t", 2, 0, 2, "\t}", 2));
        // A completion a commit character accepts.
        assert!(!typed("fo", 2, 2, 2, "obar.", 7));
        let edit = ExternalEdit::new(
            Range::new(Offset::new(0), Offset::new(2)),
            "foobar.",
            Offset::new(7),
            ExternalEditKind::Typed,
        );
        assert!(!typing_edit(
            KeyEvent::char('.'),
            "fo",
            Some(2),
            &edit,
            None
        ));
        // A closer the pairs do not add.
        let edit = ExternalEdit::new(
            Range::new(Offset::new(0), Offset::new(0)),
            "<>",
            Offset::new(1),
            ExternalEditKind::Typed,
        );
        assert!(!typing_edit(KeyEvent::char('<'), "", Some(0), &edit, None));
    }

    #[test]
    fn an_enter_edit_is_a_break_and_indents() {
        let enter = |pre: &str, caret: usize, from: usize, to: usize, text: &str, after: usize| {
            let edit = ExternalEdit::new(
                Range::new(Offset::new(from), Offset::new(to)),
                text,
                Offset::new(after),
                ExternalEditKind::Typed,
            );
            enter_edit(pre, caret, &edit)
        };
        assert!(enter("\tf()", 3, 3, 3, "\n\t\t\n\t", 6));
        assert!(enter("\tf", 2, 2, 2, "\n\t", 4));
        assert!(enter("a  b", 2, 1, 3, "\n", 2));
        // A completion accepted by Enter, and a deletion of text.
        assert!(!enter("fo", 2, 2, 2, "obar", 6));
        assert!(!enter("ab", 1, 0, 2, "\n", 1));
        assert!(!enter("ab", 1, 1, 1, "\nx", 3));
    }

    #[test]
    fn steps_count_characters() {
        for (at, n, back, want) in [
            (3, 1, true, 1),
            (1, 1, false, 3),
            (1, 0, true, 1),
            (1, 9, false, 6),
            (6, 2, true, 4),
        ] {
            let got = step_chars("aéb\nc", at, n, back);
            assert_eq!(got, want, "{n} from {at}, back {back}");
        }
    }
}
