//! Macro recording helpers.
//!
//! Free functions for macro recording, extracted from `VimEngine` to keep
//! the engine focused on orchestration. These only need the recording buffer,
//! not the full engine.

use std::fmt::Write;

use crate::document::Document;
use crate::effects::Effect;
use crate::keymap::{Key, KeyEvent, Modifiers};
use crate::primitives::{MotionType, Range, RegisterName};

use super::macro_replay::{MacroEdit, MacroSelected};
use super::text_move::{extent_back, extent_forward, TextMove};

/// Safety cap: maximum recorded keystrokes before auto-stop.
/// Prevents unbounded memory growth from pathological macros.
const MAX_RECORDING_LENGTH: usize = 100_000;

const CTRL_V: char = '\x16';
const CTRL_V_NOTATION: &str = "<C-v>";
const LT_NOTATION: &str = "<lt>";

/// Append a key to the recording buffer.
///
/// Uses raw bytes where possible (matches nvim's register format),
/// falling back to [`KeyEvent::to_vim_notation`] for keys that have
/// no single-byte representation (arrows, F-keys, modifiers, etc.).
///
/// Round-trips through [`parse_keys_from_string`](super::macro_replay::parse_keys_from_string)
/// which handles both raw bytes and Vim `<...>` notation.
///
/// Returns `false` if the buffer has reached `MAX_RECORDING_LENGTH`,
/// signaling the caller to stop recording.
pub(super) fn record_key(buf: &mut String, key: KeyEvent) -> bool {
    if buf.len() >= MAX_RECORDING_LENGTH {
        return false;
    }
    if key.modifiers().contains(Modifiers::CTRL) {
        // `<C-S-k>` and `<C-M-k>` are keys of their own.
        if let (Key::Char(c), Modifiers::CTRL) = (key.key(), key.modifiers()) {
            // Raw control byte: Ctrl-A = 0x01 .. Ctrl-Z = 0x1A.
            // Guard: only ASCII alphabetic chars map to control bytes.
            if c.is_ascii_alphabetic() {
                let ctrl_byte = c.to_ascii_lowercase() as u8 - b'a' + 1;
                // Two raw Ctrl-V bytes in a row start a text block.
                if ctrl_byte == CTRL_V as u8 && buf.ends_with(CTRL_V) {
                    buf.push_str(CTRL_V_NOTATION);
                } else {
                    buf.push(ctrl_byte as char);
                }
                return true;
            }
        }
        // Ctrl + non-char key — fall through to Vim notation
        buf.push_str(&key.to_vim_notation());
    } else if key.modifiers().is_empty() {
        match key.key() {
            // Escaped until the recording stops, which keeps it only where
            // the text after it would read as a key name.
            Key::Char('<') => buf.push_str(LT_NOTATION),
            // A typed U+0016 is the Ctrl-V byte: two in a row would start
            // an entry.
            Key::Char(CTRL_V) if buf.ends_with(CTRL_V) => buf.push_str(CTRL_V_NOTATION),
            Key::Char(c) => buf.push(c),
            Key::Escape => buf.push('\x1b'),
            Key::Enter => buf.push('\r'),
            Key::Tab => buf.push('\t'),
            Key::Backspace => buf.push('\x08'),
            // Everything else (arrows, F-keys, Space, Delete, etc.)
            // drift: non-printable keys serialise to Vim notation (<Up>, <F1>, etc.) for macro playback fidelity
            _ => buf.push_str(&key.to_vim_notation()),
        }
    } else {
        // Alt, Shift, or other modifiers — use Vim notation
        buf.push_str(&key.to_vim_notation());
    }
    true
}

/// Flush the recording buffer to the target register.
///
/// Returns a `SetRegister` effect if there was an active recording,
/// so the caller can append it to the response.
pub(super) fn flush_recording(
    recording_buffer: &mut Option<(RegisterName, String)>,
) -> Option<Effect> {
    let (register, mut keys_text) = recording_buffer.take()?;
    // Strip trailing Ctrl-O (\x0f) — when recording stops via `q` from
    // insert mode's one-shot normal (Ctrl-O q), the Ctrl-O that entered
    // one-shot mode gets recorded but shouldn't be replayed.
    while keys_text.ends_with('\x0f') {
        keys_text.pop();
    }
    unescape_lt(&mut keys_text);
    Some(Effect::set_register(
        register,
        keys_text,
        MotionType::CharWise,
    ))
}

/// Turn each `<lt>` a typed `<` was recorded as back into `<`, unless the
/// text after it would read as a key name: the register holds what was
/// typed, and replays it so.
fn unescape_lt(buf: &mut String) {
    let mut escapes = Vec::new();
    let mut pos = 0;
    while pos < buf.len() {
        if let Some((_, end)) = super::macro_replay::parse_text_block(buf.as_bytes(), pos) {
            pos = end;
            continue;
        }
        let Some(rest) = buf.get(pos..) else {
            break;
        };
        if rest.starts_with(LT_NOTATION) {
            escapes.push(pos);
            pos += LT_NOTATION.len();
            continue;
        }
        pos += super::macro_replay::notation_len(rest)
            .or_else(|| rest.chars().next().map(char::len_utf8))
            .unwrap_or(1);
    }
    for at in escapes.into_iter().rev() {
        let after = &buf[at + LT_NOTATION.len()..];
        let names_key = after.find('>').is_some_and(|end| {
            let name = format!("<{}", &after[..=end]);
            crate::keymap::KeyEvent::from_vim_notation(&name).is_some()
        });
        if !names_key {
            buf.replace_range(at..at + LT_NOTATION.len(), "<");
        }
    }
}

/// Append a text block encoding to the recording buffer.
///
/// Encodes the text block as `\x16\x16<len>:<offset>:<text>`, matching the
/// wire format parsed by [`parse_macro_entries`](super::macro_replay::parse_macro_entries).
/// This allows host-side text insertions (completions, paste, IME) to be
/// faithfully replayed as atomic blocks rather than individual keystrokes.
pub(super) fn append_text_block(buf: &mut String, text: &str, cursor_offset: usize) {
    buf.push('\x16');
    buf.push('\x16');
    // `fmt::Write` for `String` is infallible — discard the always-Ok result.
    let _ = write!(buf, "{}:{}:{}", text.len(), cursor_offset, text);
}

/// Append an edit entry: `\x16\x16e<move>:<back>:<forward>:<cursor>:<len>:<text>`,
/// `move` as [`TextMove`] writes it and all counts in characters except
/// `len`, the bytes of `text`. An edit that joined lines starts with
/// `E<back_lines>:<forward_lines>:` instead of `e`.
pub(super) fn append_edit(buf: &mut String, edit: &super::macro_replay::MacroEdit) {
    buf.push(CTRL_V);
    buf.push(CTRL_V);
    if edit.back_lines > 0 || edit.forward_lines > 0 {
        let _ = write!(buf, "E{}:{}:", edit.back_lines, edit.forward_lines);
    } else {
        buf.push('e');
    }
    let _ = write!(
        buf,
        "{}:{}:{}:{}:{}:{}",
        edit.jump,
        edit.back,
        edit.forward,
        edit.cursor,
        edit.text.len(),
        edit.text
    );
}

/// Append a selected-key entry: `\x16\x16s<move>:<t|o>:<len>:<key>`, the
/// selection from the replay's cursor to where `move` takes it, the caret
/// at its target (`t`) or its origin (`o`), `key` in key notation and
/// `len` its bytes; `T` or `O` when the edit reached `beyond` the
/// selection.
pub(super) fn append_selected(buf: &mut String, entry: &super::macro_replay::MacroSelected) {
    let side = match (entry.caret_moves, entry.beyond) {
        (true, false) => 't',
        (false, false) => 'o',
        (true, true) => 'T',
        (false, true) => 'O',
    };
    let name = entry.key.to_vim_notation();
    buf.push(CTRL_V);
    buf.push(CTRL_V);
    let _ = write!(buf, "s{}:{side}:{}:{name}", entry.to, name.len());
}

/// The edit entry for an edit of `pre` that replaced `start..end` with
/// `inserted`, leaving the caret at `caret_after`, relative to `anchor`:
/// where a replay's cursor is when it reaches the entry. An edit around
/// the anchor deletes around it; one away from it deletes before its end.
pub(super) fn macro_edit(
    pre: &str,
    anchor: usize,
    start: usize,
    end: usize,
    inserted: &str,
    caret_after: usize,
) -> super::macro_replay::MacroEdit {
    let span = |a: usize, b: usize| pre.get(a..b).unwrap_or_default();
    let count = |s: &str| u32::try_from(s.chars().count()).unwrap_or(u32::MAX);
    let end = end.min(pre.len()).max(start);
    let anchor = anchor.min(pre.len());
    let at = if start <= anchor && anchor <= end && pre.is_char_boundary(anchor) {
        anchor
    } else {
        end
    };
    let rel = caret_after.saturating_sub(start).min(inserted.len());
    let (back, back_lines) = extent_back(span(start, at));
    let (forward, forward_lines) = extent_forward(span(at, end));
    super::macro_replay::MacroEdit {
        jump: TextMove::between(pre, anchor, at, None),
        back,
        back_lines,
        forward,
        forward_lines,
        cursor: count(inserted.get(..rel).unwrap_or_default()),
        text: inserted.into(),
    }
}

/// How [`record_host_key`](super::VimEngine::record_host_key) records a key
/// the host typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HostRecord {
    /// The key, its edit made outside an Insert session.
    Key,
    /// The key, or its edit when typing the key makes another (an accepted
    /// completion).
    Typed,
    /// The key over a selection, its edit reaching beyond the selection
    /// when set.
    Selected(Range, bool),
}

/// What [`record_host_key`](super::VimEngine::record_host_key) appends
/// instead of the key.
enum Entry {
    Edit(MacroEdit),
    Selected(MacroSelected),
}

// ═══════════════════════════════════════════════════════════════════════
// VimEngine recording API
// ═══════════════════════════════════════════════════════════════════════

impl super::VimEngine {
    /// Append a key to the recording buffer.
    ///
    /// If the safety cap is reached, the buffer is flushed to the target
    /// register (preserving recorded content), recording state is cleaned up,
    /// and effects are emitted to the response so the host can update UI.
    pub(super) fn record_key(&mut self, key: KeyEvent, response: &mut super::Response) {
        self.recording.pending_tail = None;
        if let Some((_reg, ref mut buf)) = self.recording.buffer {
            if !record_key(buf, key) {
                // Safety cap reached — flush to register (preserving content),
                // stop recording cleanly, and notify.
                if let Some(eff) = flush_recording(&mut self.recording.buffer) {
                    self.apply_effect(&eff);
                    response.effects.push(eff);
                }
                self.state.macros_mut().stop_recording();
                self.parser.set_recording(None);
                response.effects.push(Effect::StopRecording);
                response.effects.push(Effect::ShowInfo {
                    info: crate::effects::InfoMessage::Text(crate::VimString::new(
                        "Recording stopped (limit)",
                    )),
                });
            }
        }
    }

    /// [`record_key`](Self::record_key) for a typed key that has not run
    /// yet: it waits in a mapping prefix or in typeahead.
    pub(super) fn record_pending_key(&mut self, key: KeyEvent, response: &mut super::Response) {
        let len = self.recording.buffer.as_ref().map(|(_, buf)| buf.len());
        self.record_key(key, response);
        if self.recording.buffer.is_some() {
            self.recording.pending_tail = len;
        }
    }

    /// Record a key the host typed live, with the edit it made: the key,
    /// which a replay types again (through the host when it types
    /// replays), as a register holds the keys typed (getchar.c
    /// `gotchars()`), over a selection made again from the replay's cursor;
    /// else the edit, relative to the macro anchor (an accepted
    /// completion). No-op unless recording.
    pub(super) fn record_host_key(
        &mut self,
        key: KeyEvent,
        edit: &crate::execution::ExternalEdit,
        how: HostRecord,
        response: &mut super::Response,
    ) {
        if self.recording.buffer.is_none() || self.fork_active {
            return;
        }
        let caret = self
            .state
            .insert_state()
            .and_then(super::typed_edit::session_caret);
        if let HostRecord::Selected(selection, _) = how {
            // Where the selecting keys started, when moves no macro records
            // took the caret there first.
            let (start, end) = (selection.start().get(), selection.end().get());
            let from = if caret == Some(start) { end } else { start };
            if self.macro_anchor.is_some_and(|a| a != start && a != end) {
                if let Some(shadow) = self.shadow.take() {
                    self.record_due_jump(shadow.text(), from);
                    self.shadow = Some(shadow);
                }
            }
        }
        let entry = self.shadow.as_ref().and_then(|shadow| {
            let pre = shadow.text();
            let start = edit.deleted.start().get().min(pre.len());
            let end = edit.deleted.end().get().min(pre.len());
            let anchor = self
                .macro_anchor
                .or_else(|| {
                    self.state
                        .insert_state()
                        .and_then(super::typed_edit::session_caret)
                })
                .unwrap_or(end);
            match how {
                HostRecord::Typed => {
                    let types_again = if super::key_claim::insert_acts(&key) {
                        let pairs = self.options.auto_pairs();
                        super::insert_redo::typing_edit(key, pre, caret, edit, pairs)
                    } else {
                        !super::insert_redo::accepts_text(key, pre, caret, edit)
                    };
                    if types_again {
                        return None;
                    }
                }
                HostRecord::Key => return None,
                HostRecord::Selected(selection, beyond) => {
                    if let Some(at) = caret.filter(|&c| pre.is_char_boundary(c)) {
                        return Some(Entry::Selected(
                            self.macro_selected(key, pre, anchor, at, selection, beyond),
                        ));
                    }
                }
            }
            Some(Entry::Edit(macro_edit(
                pre,
                anchor,
                start,
                end,
                &edit.inserted,
                edit.caret_after.get(),
            )))
        });
        match entry {
            Some(Entry::Edit(entry)) => {
                self.macro_jump_due = false;
                self.append_edit_to_recording(&entry);
            }
            Some(Entry::Selected(entry)) => {
                self.macro_jump_due = false;
                if let Some((_reg, ref mut buf)) = self.recording.buffer {
                    if buf.len() + 64 <= MAX_RECORDING_LENGTH {
                        append_selected(buf, &entry);
                    }
                }
            }
            None => {
                if self.macro_jump_due {
                    // The shadow holds the text before the edit.
                    if let (Some(shadow), Some(caret)) = (self.shadow.take(), caret) {
                        self.record_due_jump(shadow.text(), caret);
                        self.shadow = Some(shadow);
                    }
                }
                self.record_key(key, response);
            }
        }
        self.macro_anchor = Some(edit.caret_after.get());
    }

    /// The entry for `key` typed over `selection` of `pre` with the caret at
    /// `caret`: the selection from where the replay's cursor is, or in the
    /// direction the caret moved when the replay's cursor is elsewhere.
    fn macro_selected(
        &self,
        key: KeyEvent,
        pre: &str,
        anchor: usize,
        caret: usize,
        selection: Range,
        beyond: bool,
    ) -> MacroSelected {
        let end = selection.end().get().min(pre.len());
        let start = selection.start().get().min(end);
        let forward = match anchor {
            a if a == start => true,
            a if a == end => false,
            _ => caret != start,
        };
        let (from, to) = if forward { (start, end) } else { (end, start) };
        MacroSelected {
            to: TextMove::between(pre, from, to, self.shift_edge_at(to)),
            caret_moves: caret == to,
            key,
            beyond,
        }
    }

    /// Record a caret key the host acted on in Insert mode, which moved the
    /// caret from `from` to `to` (getchar.c `gotchars()` records every typed
    /// key). A Shift move is a selection in the host and a word or page
    /// move in Vim, a key Insert mode does not act on would replay as
    /// nothing, and a character with Ctrl, Alt or Meta would edit text:
    /// those are not recorded, and the next recorded input jumps from the
    /// macro anchor to where they left the caret.
    pub(super) fn record_host_caret_key(
        &mut self,
        key: KeyEvent,
        text: &str,
        from: usize,
        to: usize,
        response: &mut super::Response,
    ) {
        if self.recording.buffer.is_none() || self.fork_active {
            return;
        }
        if let Key::Char(_) = key.key() {
            let chord = Modifiers::CTRL | Modifiers::ALT | Modifiers::META;
            if from == to {
                return;
            }
            if key.modifiers().intersects(chord) {
                self.macro_anchor.get_or_insert(from);
                self.macro_jump_due = true;
            } else {
                // A character typed over a closer.
                self.record_due_jump(text, from);
                self.record_key(key, response);
                self.macro_anchor = Some(to);
            }
            return;
        }
        if key.modifiers().contains(Modifiers::SHIFT) || !super::key_claim::insert_acts(&key) {
            self.macro_anchor.get_or_insert(from);
            self.macro_jump_due = true;
            return;
        }
        // An arrow after a Shift move drops the selection at one of its
        // ends instead of moving one character.
        let one = |a: usize, b: usize| text.get(a..b).is_some_and(|s| s.chars().count() == 1);
        let dropped_selection = self.macro_jump_due
            && key.modifiers().is_empty()
            && match key.key() {
                Key::Left => !one(to, from),
                Key::Right => !one(from, to),
                _ => false,
            };
        if dropped_selection {
            return;
        }
        self.record_due_jump(text, from);
        self.record_key(key, response);
        self.macro_anchor = Some(to);
    }

    /// Record the jump from the macro anchor to `caret` that a move no
    /// macro records left due, as an edit entry that changes no text.
    pub(super) fn record_due_jump(&mut self, text: &str, caret: usize) {
        if self.fork_active || !std::mem::take(&mut self.macro_jump_due) {
            return;
        }
        let Some(anchor) = self.macro_anchor.replace(caret) else {
            return;
        };
        if caret == anchor {
            return;
        }
        self.append_edit_to_recording(&MacroEdit {
            jump: TextMove::between(text, anchor, caret, self.shift_edge_at(caret)),
            ..MacroEdit::default()
        });
    }

    /// Keep the macro anchor at the cursor `effects` leave, or at
    /// `fallback` when a recording has none yet. Drops it when no macro is
    /// recorded.
    pub(super) fn follow_macro_anchor(&mut self, effects: &[Effect], fallback: Option<usize>) {
        if self.recording.buffer.is_none() {
            self.macro_anchor = None;
            self.macro_jump_due = false;
            return;
        }
        let moved = effects.iter().rev().find_map(|e| match e {
            Effect::SetCursor { offset } => Some(offset.get()),
            _ => None,
        });
        if let Some(at) = moved.or(self.macro_anchor).or(fallback) {
            self.macro_anchor = Some(at);
        }
    }

    /// Move the macro anchor with an edit nothing recorded, which replaced
    /// `old_len` bytes at `offset` with `new_len`.
    pub(super) const fn shift_macro_anchor(
        &mut self,
        offset: usize,
        old_len: usize,
        new_len: usize,
    ) {
        if let Some(anchor) = self.macro_anchor.as_mut() {
            if *anchor >= offset + old_len {
                *anchor = *anchor - old_len + new_len;
            } else if *anchor > offset {
                *anchor = offset;
            }
        }
    }

    /// Flush the recording buffer to the target register.
    pub(super) fn flush_recording(&mut self, response: &mut super::Response) {
        // Vim getchar.c `get_recorded()` drops the keys recorded last, the
        // ones that stopped the recording: a typed key that stops it is
        // never recorded here, but one that waited in a prefix was.
        let tail = self.recording.pending_tail.take();
        let typed = self
            .typeahead
            .key_flags
            .contains(super::typeahead::TypeaheadFlags::TYPED);
        if let (Some(len), false, Some((_, buf))) = (tail, typed, self.recording.buffer.as_mut()) {
            if buf.is_char_boundary(len) {
                buf.truncate(len);
            }
        }
        if let Some(eff) = flush_recording(&mut self.recording.buffer) {
            self.apply_effect(&eff);
            response.effects.push(eff);
        }
    }

    /// Append literal text to the macro recording buffer.
    ///
    /// Used by the shell to record host-side text mutations (e.g. completion
    /// confirmation) that bypass the engine's normal key processing pipeline.
    /// Keys reported through
    /// [`reconcile_typed_edit`](super::VimEngine::reconcile_typed_edit) are
    /// recorded already. A typed `<` should be passed as `<lt>`.
    /// Only printable characters should be passed — control sequences are not
    /// escaped. No-op if not currently recording.
    pub fn append_to_recording(&mut self, text: &str) {
        if let Some((_reg, ref mut buf)) = self.recording.buffer {
            if buf.len() + text.len() > MAX_RECORDING_LENGTH {
                return;
            }
            buf.push_str(text);
        }
    }

    /// Append a text block to the macro recording buffer.
    ///
    /// Records host-side text mutations (completions, paste, IME) using the
    /// text block encoding (`\x16\x16<len>:<offset>:<text>`) so they can be
    /// faithfully replayed as atomic insertions rather than individual keystrokes.
    /// No-op if not currently recording.
    ///
    /// # Arguments
    /// * `text` - The text content to record.
    /// * `cursor_offset` - Cursor byte offset relative to start of inserted text.
    pub fn append_text_block_to_recording(&mut self, text: &str, cursor_offset: usize) {
        if let Some((_reg, ref mut buf)) = self.recording.buffer {
            if buf.len() + text.len() + 20 > MAX_RECORDING_LENGTH {
                return;
            }
            append_text_block(buf, text, cursor_offset);
        }
    }

    /// Append an edit entry to the macro recording buffer. No-op if not
    /// currently recording.
    pub(super) fn append_edit_to_recording(&mut self, edit: &super::macro_replay::MacroEdit) {
        if let Some((_reg, ref mut buf)) = self.recording.buffer {
            if buf.len() + edit.text.len() + 64 <= MAX_RECORDING_LENGTH {
                append_edit(buf, edit);
            }
        }
    }

    /// Append N backspace characters to the macro recording buffer.
    ///
    /// Used before a TextBlock when a completion replaces text that differs
    /// from the inserted prefix (case-insensitive or fuzzy match). On replay,
    /// the backspaces erase the stale prefix typed by preceding keystrokes.
    pub fn append_backspaces_to_recording(&mut self, count: usize) {
        if let Some((_reg, ref mut buf)) = self.recording.buffer {
            if buf.len() + count > MAX_RECORDING_LENGTH {
                return;
            }
            for _ in 0..count {
                buf.push('\x08');
            }
        }
    }
}
