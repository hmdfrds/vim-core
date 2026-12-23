//! Macro replay frame stack, key parsing, and interception.
//!
//! Centralizes all macro-related logic extracted from `engine.rs`:
//! - [`MacroFrame`] — replay frame for the engine's macro stack
//! - [`MacroEntry`] — single entry in a macro (keystroke or text block)
//! - [`MacroOutput`] — public return type from macro/typeahead draining
//! - [`parse_keys_from_string`] — register text → key event conversion
//! - [`parse_macro_entries`] — register text → mixed key/text-block entries
//! - [`intercept_macro_effects`] — extracts `PlayMacro` effects from responses
//! - [`resolve_and_parse_macro`] — register resolution and entry parsing

use std::num::NonZeroU32;

use super::insert_redo::ReplayStroke;
use super::text_move::TextMove;
use super::Response;
use crate::commands::ex::effects as ex_effects;
use crate::errors::VimError;
use crate::keymap::KeyEvent;
use crate::primitives::RegisterName;
use crate::state::VimState;

/// Convert `MacroRecursionError` into `VimError::RecursiveMacro`.
///
/// Lives in the `execution` layer (not `errors`) to avoid an upward
/// dependency from `errors` → `state`.
impl From<crate::state::MacroRecursionError> for VimError {
    fn from(err: crate::state::MacroRecursionError) -> Self {
        Self::RecursiveMacro {
            register: err.register().char(),
            depth: err.depth() as usize,
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════
// Types
// ═══════════════════════════════════════════════════════════════════════

/// A single entry in a macro register's parsed content.
///
/// Macro registers store a mix of keystrokes and text blocks. Keystrokes
/// go through full dispatch (including auto-pairs); text blocks are made
/// as the edit they record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::execution::engine) enum MacroEntry {
    /// A keystroke that goes through full dispatch (including auto-pairs).
    Key(KeyEvent),
    /// Text inserted as a block (completion, paste, IME).
    TextBlock {
        text: String,
        /// Cursor byte offset relative to the start of the inserted text.
        /// E.g., 1 for `"()"` means cursor lands between the parens.
        cursor_offset: usize,
    },
    /// An edit the host made, relative to where the replay's cursor is.
    Edit(MacroEdit),
    /// A key the host typed over a selection.
    Selected(MacroSelected),
}

/// An edit a macro makes again: the cursor moves by `jump`, then `back`
/// characters before it and `forward` after it are replaced by `text`, with
/// the cursor left `cursor` characters into `text`. `back_lines` and
/// `forward_lines` are as for
/// [`InsertStroke::Edit`](crate::state::InsertStroke::Edit).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(in crate::execution::engine) struct MacroEdit {
    pub jump: TextMove,
    pub back: u32,
    pub back_lines: u32,
    pub forward: u32,
    pub forward_lines: u32,
    pub text: crate::VimString,
    pub cursor: u32,
}

/// A key a macro types over a selection: from the cursor to where `to`
/// takes it, with the caret there when it `caret_moves`, else at the
/// cursor. The live edit reached `beyond` the selection when set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::execution::engine) struct MacroSelected {
    pub to: TextMove,
    pub caret_moves: bool,
    pub key: KeyEvent,
    pub beyond: bool,
}

impl MacroEdit {
    /// The edit a text block makes: `text` inserted, the cursor
    /// `cursor_offset` bytes into it.
    fn from_text_block(text: &str, cursor_offset: usize) -> Self {
        let mut at = cursor_offset.min(text.len());
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        Self {
            text: text.into(),
            cursor: u32::try_from(text[..at].chars().count()).unwrap_or(u32::MAX),
            ..Self::default()
        }
    }
}

/// Output from draining the macro replay / typeahead system: a key to
/// feed through `process()`.
///
/// Variants may be added: a host that drains the engine itself matches with
/// a wildcard arm, or drains with `while let Some(output)` and `if let`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MacroOutput {
    /// A keystroke for the engine to process normally. A text block of a
    /// macro comes as [`Key::Insert`](crate::keymap::Key::Insert), which
    /// `process()` makes as the recorded edit.
    Key(KeyEvent),
}

/// A single macro replay frame on the stack.
///
/// Each `@{register}` invocation pushes one frame. Nested macros push
/// additional frames. The frame replays its `entries` vector `remaining_repeats`
/// times by resetting the cursor — no memory duplication for counts.
#[derive(Debug, Clone)]
pub(super) struct MacroFrame {
    /// Pre-parsed entry sequence from the register (keys and text blocks).
    pub entries: Vec<MacroEntry>,
    /// Current position within `entries`.
    pub cursor: usize,
    /// How many more times to replay (starts at count, decrements).
    pub remaining_repeats: NonZeroU32,
    /// The tags of the keys that ran it.
    pub tags: crate::primitives::Tags,
    /// The keys that waited in the typeahead when the macro started, which
    /// run after it (register.c `do_execreg()` inserts the register before
    /// them).
    pub after: Vec<super::typeahead::TypeaheadEntry>,
}

// ═══════════════════════════════════════════════════════════════════════
// Macro interception (extracted from engine.rs)
// ═══════════════════════════════════════════════════════════════════════

/// Process pre-collected `PlayMacro` effects: resolve registers, parse keys, push frames.
///
/// The `macro_plays` are already extracted from the response by the single-pass
/// `process_effects()` — no re-scanning needed. The engine owns the replay;
/// the shell sees no macro effects.
pub(super) fn process_macro_plays(
    state: &mut VimState,
    macro_stack: &mut Vec<MacroFrame>,
    macro_plays: smallvec::SmallVec<[(RegisterName, NonZeroU32); 2]>,
    response: &mut Response,
    options: &crate::primitives::VimOptions,
    tags: &crate::primitives::Tags,
) {
    for (register, count) in macro_plays {
        match resolve_and_parse_macro(state, register, options) {
            Ok(Some(entries)) => {
                macro_stack.push(MacroFrame {
                    entries,
                    cursor: 0,
                    remaining_repeats: count,
                    tags: tags.clone(),
                    after: Vec::new(),
                });
            }
            Ok(None) => {
                // resolve_and_parse_macro already called end_replay() on empty
                // For sentinel errors, emit ShowError
                if register == RegisterName::LAST_MACRO && state.macros().last_played().is_none() {
                    response.extend_effects(ex_effects::show_error(
                        crate::errors::VimError::NoPreviousRegister,
                    ));
                }
            }
            Err(vim_error) => {
                response.extend_effects(ex_effects::show_error(vim_error));
            }
        }
    }
}

/// Resolve register (handling `@@` sentinel) and parse content to entries.
///
/// Returns `None` for empty/missing registers or unresolvable `@@`.
/// Returns `Err(VimError::RecursiveMacro)` when recursion limit is hit.
/// Manages `begin_replay`/`end_replay` lifecycle.
fn resolve_and_parse_macro(
    state: &mut VimState,
    register: RegisterName,
    options: &crate::primitives::VimOptions,
) -> Result<Option<Vec<MacroEntry>>, crate::errors::VimError> {
    // Resolve '@@' sentinel → last played register
    let register = if register == RegisterName::LAST_MACRO {
        match state.macros().last_played() {
            Some(r) => r,
            None => return Ok(None),
        }
    } else {
        register
    };

    // Recursion guard — surfaces E223 instead of silently returning None
    state.macros_mut().begin_replay(register)?;

    // Read and parse register content.
    // Special case: the `.` register (LAST_INSERT) stores last-inserted text
    // in a dedicated VimState field, not in the register store.
    let entries = if register == RegisterName::LAST_INSERT {
        let text = state.last_inserted_text();
        if text.is_empty() {
            state.macros_mut().end_replay();
            return Ok(None);
        }
        parse_macro_entries(text)
    } else {
        match state.registers().get_aliased(register, options) {
            Some(content) if !content.is_empty() => parse_macro_entries(content.text()),
            _ => {
                state.macros_mut().end_replay();
                return Ok(None);
            }
        }
    };

    if entries.is_empty() {
        state.macros_mut().end_replay();
        return Ok(None);
    }

    Ok(Some(entries))
}

// ═══════════════════════════════════════════════════════════════════════
// Entry parsing (text block + key)
// ═══════════════════════════════════════════════════════════════════════

/// Parse raw register text into a sequence of [`MacroEntry`] values.
///
/// Handles three notations:
/// 1. **Raw characters** — printable chars, control codes, escape, etc.
/// 2. **Vim key notation** — `<C-w>`, `<CR>`, `<Esc>`, `<Up>`, etc.
/// 3. **Text block encoding** — `\x16\x16<len>:<offset>:<text>` for block
///    insertions (completion, paste, IME), and the edit and selected-key
///    entries of [`parse_text_block`].
///
/// Register text may contain a mix of all three when populated via
/// recording (`q{reg}`), `:let @a = "..."`, or host-injected text blocks.
#[must_use]
pub(in crate::execution::engine) fn parse_macro_entries(text: &str) -> Vec<MacroEntry> {
    let mut entries = Vec::new();
    let bytes = text.as_bytes();
    let mut pos = 0;

    while pos < bytes.len() {
        if let Some((entry, end)) = parse_text_block(bytes, pos) {
            entries.push(entry);
            pos = end;
            continue;
        }

        // Delegate to the key-parsing logic for non-text-block content.
        // We need to work character-by-character from this byte position.
        let Some(remaining) = text.get(pos..) else {
            break;
        };
        let Some(c) = remaining.chars().next() else {
            break;
        };

        if let Some(len) = notation_len(remaining) {
            if let Some(key) = remaining.get(..len).and_then(KeyEvent::from_vim_notation) {
                entries.push(MacroEntry::Key(key));
                pos += len;
                continue;
            }
        }

        // Raw character mapping
        let key = match c {
            '\x1b' => KeyEvent::escape(),
            '\r' | '\n' => KeyEvent::enter(),
            '\t' => KeyEvent::tab(),
            '\x08' | '\x7f' => KeyEvent::backspace(),
            // Control characters: Ctrl-A (0x01) through Ctrl-Z (0x1A)
            // (0x16 = Ctrl-V is handled here as a lone Ctrl-V, since
            // double Ctrl-V was already caught above)
            '\x01'..='\x1a' => {
                let letter = (b'a' + (c as u8) - 1) as char;
                KeyEvent::ctrl(letter)
            }
            c => KeyEvent::char(c),
        };
        entries.push(MacroEntry::Key(key));
        pos += c.len_utf8();
    }

    entries
}

/// The length of the key name `text` starts with: `<`, up to the first `>`,
/// naming a key.
pub(in crate::execution::engine) fn notation_len(text: &str) -> Option<usize> {
    if !text.starts_with('<') {
        return None;
    }
    let end = text.find('>')?;
    KeyEvent::from_vim_notation(text.get(..=end)?).map(|_| end + 1)
}

/// The text block that starts at `pos`, and where it ends.
///
/// Two Ctrl-V bytes start one: `<len>:<offset>:<text>` inserts `text` and
/// moves the cursor `offset` bytes into it. The entries
/// [`append_edit`](super::recording::append_edit) and
/// [`append_selected`](super::recording::append_selected) write are the
/// others; `s<jump>:<b|a><n>:<len>:<key>`, which selected `n` characters
/// before or after the cursor, is read too. A third Ctrl-V byte makes the
/// first one a key.
pub(in crate::execution::engine) fn parse_text_block(
    bytes: &[u8],
    pos: usize,
) -> Option<(MacroEntry, usize)> {
    if bytes.get(pos..pos + 2)? != [0x16, 0x16] {
        return None;
    }
    let mut at = pos + 2;
    let field = |at: &mut usize| -> Option<usize> {
        let (value, end) = parse_decimal(bytes, *at)?;
        (bytes.get(end) == Some(&b':')).then_some(())?;
        *at = end + 1;
        Some(value)
    };
    let take_text = |at: usize, len: usize| -> Option<(String, usize)> {
        let end = at.checked_add(len)?.min(bytes.len());
        let text = String::from_utf8_lossy(bytes.get(at..end)?).into_owned();
        Some((text, end))
    };
    let take_move = |at: &mut usize| -> Option<TextMove> {
        let len = bytes.get(*at..)?.iter().position(|&b| b == b':')?;
        let name = std::str::from_utf8(bytes.get(*at..*at + len)?).ok()?;
        *at += len + 1;
        TextMove::parse(name)
    };
    if bytes.get(at) == Some(&b's') {
        at += 1;
        let mut to = take_move(&mut at)?;
        let side = *bytes.get(at)?;
        at += 1;
        let mut caret_moves = side.eq_ignore_ascii_case(&b't');
        match side.to_ascii_lowercase() {
            b't' | b'o' => {
                (bytes.get(at) == Some(&b':')).then_some(())?;
                at += 1;
            }
            // The jump before the selection was made by its keys.
            b'b' | b'a' => {
                let n = i64::try_from(field(&mut at)?).ok()?;
                let end = TextMove::chars(if side.eq_ignore_ascii_case(&b'b') {
                    -n
                } else {
                    n
                });
                caret_moves = !to.is_none();
                if to.is_none() {
                    to = end;
                }
            }
            _ => return None,
        }
        let len = field(&mut at)?;
        let (name, end) = take_text(at, len)?;
        let key = match name.chars().count() {
            1 => KeyEvent::char(name.chars().next()?),
            _ => KeyEvent::from_vim_notation(&name)?,
        };
        let entry = MacroEntry::Selected(MacroSelected {
            to,
            caret_moves,
            key,
            beyond: side.is_ascii_uppercase(),
        });
        return Some((entry, end));
    }
    if let Some(b'e' | b'E') = bytes.get(at) {
        let joins = bytes.get(at) == Some(&b'E');
        at += 1;
        let mut lines = || -> Option<u32> {
            if joins {
                u32::try_from(field(&mut at)?).ok()
            } else {
                Some(0)
            }
        };
        let (back_lines, forward_lines) = (lines()?, lines()?);
        let jump = take_move(&mut at)?;
        let back = u32::try_from(field(&mut at)?).ok()?;
        let forward = u32::try_from(field(&mut at)?).ok()?;
        let cursor = u32::try_from(field(&mut at)?).ok()?;
        let len = field(&mut at)?;
        let (text, end) = take_text(at, len)?;
        let edit = MacroEdit {
            jump,
            back,
            back_lines,
            forward,
            forward_lines,
            text: text.as_str().into(),
            cursor,
        };
        return Some((MacroEntry::Edit(edit), end));
    }
    let len = field(&mut at)?;
    let cursor_offset = field(&mut at)?;
    let (text, end) = take_text(at, len)?;
    Some((
        MacroEntry::TextBlock {
            text,
            cursor_offset,
        },
        end,
    ))
}

/// Parse decimal digits from `bytes` starting at `pos`: the value and the
/// position after the last digit, `None` without a digit.
fn parse_decimal(bytes: &[u8], mut pos: usize) -> Option<(usize, usize)> {
    let start = pos;
    let mut value: usize = 0;
    while let Some(&b) = bytes.get(pos) {
        if !b.is_ascii_digit() {
            break;
        }
        value = value.saturating_mul(10).saturating_add((b - b'0') as usize);
        pos += 1;
    }
    (pos > start).then_some((value, pos))
}

/// Parse raw register text into a sequence of `KeyEvent`s.
///
/// Handles two notations:
/// 1. **Raw characters** — printable chars, control codes, escape, etc.
/// 2. **Vim key notation** — `<C-w>`, `<CR>`, `<Esc>`, `<Up>`, etc.
///
/// Register text may contain a mix of both when populated via
/// recording (`q{reg}`) or `:let @a = "..."`.
///
/// **Note:** Text blocks (`\x16\x16...`) are silently filtered out.
/// Use `parse_macro_entries` to preserve them.
#[must_use]
pub fn parse_keys_from_string(text: &str) -> Vec<KeyEvent> {
    parse_macro_entries(text)
        .into_iter()
        .filter_map(|entry| match entry {
            MacroEntry::Key(key) => Some(key),
            MacroEntry::TextBlock { .. } | MacroEntry::Edit(_) | MacroEntry::Selected(_) => None,
        })
        .collect()
}

// ═══════════════════════════════════════════════════════════════════════
// VimEngine macro replay API
// ═══════════════════════════════════════════════════════════════════════

impl super::VimEngine {
    /// Advance the macro frame stack and return the next entry.
    ///
    /// This is the internal engine for macro draining. It walks the frame
    /// stack: returns the next entry from the top frame (key or text block),
    /// handles repeat counts by resetting the cursor, and pops exhausted
    /// frames (decrementing replay depth in `MacroState`).
    ///
    /// Returns `None` when all frames are exhausted (replay complete), or
    /// when a frame that ends gives the typeahead back its waiting keys.
    ///
    /// Used by [`drain_next_key()`](Self::drain_next_key).
    pub(in crate::execution::engine) fn pump_macro_key(&mut self) -> Option<MacroOutput> {
        loop {
            let frame = self.typeahead.macro_stack.last_mut()?;

            // Return next entry from current frame
            if let Some(entry) = frame.entries.get(frame.cursor) {
                frame.cursor += 1;
                self.typeahead.last_drained_tags = frame.tags.clone();
                let edit = match entry {
                    MacroEntry::Key(key) => {
                        return Some(MacroOutput::Key(*key));
                    }
                    MacroEntry::TextBlock {
                        text,
                        cursor_offset,
                    } => MacroEdit::from_text_block(text, *cursor_offset),
                    MacroEntry::Edit(edit) => edit.clone(),
                    MacroEntry::Selected(selected) => {
                        let key = selected.key;
                        self.typeahead.last_drained_stroke =
                            Some(Box::new(ReplayStroke::MacroSelected(*selected)));
                        return Some(MacroOutput::Key(key));
                    }
                };
                self.typeahead.last_drained_stroke = Some(Box::new(ReplayStroke::MacroEdit(edit)));
                return Some(MacroOutput::Key(KeyEvent::new(
                    crate::keymap::Key::Insert,
                    crate::keymap::Modifiers::NONE,
                )));
            }

            // Current pass exhausted — check for more repeats
            let r = frame.remaining_repeats.get() - 1;
            if let Some(remaining) = NonZeroU32::new(r) {
                frame.remaining_repeats = remaining;
                frame.cursor = 0;
                // Continue loop to return first entry of next repeat
                continue;
            }

            // Frame complete — pop it and decrement depth
            let frame = self.typeahead.macro_stack.pop();
            self.state.macros_mut().end_replay();
            if let Some(frame) = frame.filter(|frame| !frame.after.is_empty()) {
                self.typeahead.buffer.inject_front(frame.after);
                return None;
            }
            // Continue loop to try parent frame (if nested)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ─── Existing parse_keys_from_string tests ───────────────────────────

    #[test]
    fn test_parse_register_basic() {
        let keys = parse_keys_from_string("iHello");
        assert_eq!(keys.len(), 6);
        assert_eq!(keys[0], KeyEvent::char('i'));
        assert_eq!(keys[1], KeyEvent::char('H'));
        assert_eq!(keys[5], KeyEvent::char('o'));
    }

    #[test]
    fn test_parse_register_escape() {
        let keys = parse_keys_from_string("iHi\x1b");
        assert_eq!(keys.len(), 4);
        assert_eq!(keys[3], KeyEvent::escape());
    }

    #[test]
    fn test_parse_register_ctrl() {
        let keys = parse_keys_from_string("\x01\x17"); // Ctrl-A, Ctrl-W
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0], KeyEvent::ctrl('a'));
        assert_eq!(keys[1], KeyEvent::ctrl('w'));
    }

    #[test]
    fn test_parse_register_enter_tab() {
        let keys = parse_keys_from_string("\n\t");
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0], KeyEvent::enter());
        assert_eq!(keys[1], KeyEvent::tab());
    }

    #[test]
    fn test_parse_register_empty() {
        let keys = parse_keys_from_string("");
        assert!(keys.is_empty());
    }

    #[test]
    fn test_parse_register_vim_notation() {
        let keys = parse_keys_from_string("i<CR><Esc>");
        assert_eq!(keys.len(), 3);
        assert_eq!(keys[0], KeyEvent::char('i'));
        assert_eq!(keys[1], KeyEvent::enter());
        assert_eq!(keys[2], KeyEvent::escape());
    }

    #[test]
    fn test_parse_register_ctrl_notation() {
        let keys = parse_keys_from_string("<C-w>j");
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0], KeyEvent::ctrl('w'));
        assert_eq!(keys[1], KeyEvent::char('j'));
    }

    #[test]
    fn test_parse_register_mixed() {
        // Mix of raw chars, raw control codes, and Vim notation
        let keys = parse_keys_from_string("dd<C-w>j\x1b");
        assert_eq!(keys.len(), 5);
        assert_eq!(keys[0], KeyEvent::char('d'));
        assert_eq!(keys[1], KeyEvent::char('d'));
        assert_eq!(keys[2], KeyEvent::ctrl('w'));
        assert_eq!(keys[3], KeyEvent::char('j'));
        assert_eq!(keys[4], KeyEvent::escape());
    }

    #[test]
    fn test_parse_register_invalid_notation_literal() {
        // '<' without valid closing — treated as literal
        let keys = parse_keys_from_string("a<bc");
        assert_eq!(keys.len(), 4);
        assert_eq!(keys[0], KeyEvent::char('a'));
        assert_eq!(keys[1], KeyEvent::char('<'));
        assert_eq!(keys[2], KeyEvent::char('b'));
        assert_eq!(keys[3], KeyEvent::char('c'));
    }

    #[test]
    fn test_macro_frame_cursor_reset() {
        // Verify that MacroFrame replays via cursor reset
        let mut frame = MacroFrame {
            entries: vec![
                MacroEntry::Key(KeyEvent::char('j')),
                MacroEntry::Key(KeyEvent::char('k')),
            ],
            cursor: 0,
            remaining_repeats: NonZeroU32::new(3).unwrap(),
            tags: crate::primitives::Tags::new(),
            after: Vec::new(),
        };

        let mut collected = Vec::new();
        loop {
            if frame.cursor < frame.entries.len() {
                if let MacroEntry::Key(key) = &frame.entries[frame.cursor] {
                    collected.push(*key);
                }
                frame.cursor += 1;
            } else {
                let r = frame.remaining_repeats.get() - 1;
                if let Some(new_r) = NonZeroU32::new(r) {
                    frame.remaining_repeats = new_r;
                    frame.cursor = 0;
                } else {
                    break;
                }
            }
        }

        // 3 repeats x 2 keys = 6 total
        assert_eq!(collected.len(), 6);
        assert_eq!(collected[0], KeyEvent::char('j'));
        assert_eq!(collected[1], KeyEvent::char('k'));
        assert_eq!(collected[2], KeyEvent::char('j')); // 2nd repeat
        assert_eq!(collected[4], KeyEvent::char('j')); // 3rd repeat
    }

    #[test]
    fn from_macro_recursion_error() {
        use crate::state::MacroState;
        let mut macros = MacroState::new();
        let reg = crate::primitives::RegisterName::new_unchecked('q');
        for _ in 0..crate::state::MAX_MACRO_DEPTH {
            macros
                .begin_replay(reg)
                .expect("should not error before limit");
        }
        let err = macros.begin_replay(reg).unwrap_err();
        let vim_err: VimError = err.into();
        assert!(matches!(
            vim_err,
            VimError::RecursiveMacro { register: 'q', .. }
        ));
        assert!(vim_err.to_string().starts_with("E223:"));
    }

    // ─── parse_macro_entries tests ───────────────────────────────────────

    #[test]
    fn parse_entries_no_text_blocks() {
        let entries = parse_macro_entries("iprint\x1b");
        assert!(entries.iter().all(|e| matches!(e, MacroEntry::Key(_))));
        assert_eq!(entries.len(), 7); // i, p, r, i, n, t, Esc
    }

    #[test]
    fn parse_entries_text_block_simple() {
        let entries = parse_macro_entries("\x16\x162:1:()");
        assert_eq!(entries.len(), 1);
        match &entries[0] {
            MacroEntry::TextBlock {
                text,
                cursor_offset,
            } => {
                assert_eq!(text, "()");
                assert_eq!(*cursor_offset, 1);
            }
            _ => panic!("expected TextBlock"),
        }
    }

    #[test]
    fn parse_entries_mixed() {
        let input = format!("iprint\x16\x162:1:()\"hello\x1b");
        let entries = parse_macro_entries(&input);
        // i,p,r,i,n,t = 6 keys, TextBlock("()",1), ",h,e,l,l,o = 6 keys, Esc = 1 key
        assert_eq!(entries.len(), 14);
        assert!(matches!(
            &entries[6],
            MacroEntry::TextBlock {
                text,
                cursor_offset
            } if text == "()" && *cursor_offset == 1
        ));
        assert!(matches!(&entries[0], MacroEntry::Key(_)));
        assert!(matches!(&entries[13], MacroEntry::Key(_)));
    }

    #[test]
    fn parse_entries_text_block_with_colon() {
        let entries = parse_macro_entries("\x16\x163:3:a:b");
        assert_eq!(entries.len(), 1);
        match &entries[0] {
            MacroEntry::TextBlock {
                text,
                cursor_offset,
            } => {
                assert_eq!(text, "a:b");
                assert_eq!(*cursor_offset, 3);
            }
            _ => panic!("expected TextBlock"),
        }
    }

    #[test]
    fn parse_entries_cursor_offset_at_end() {
        let entries = parse_macro_entries("\x16\x165:5:hello");
        match &entries[0] {
            MacroEntry::TextBlock {
                text,
                cursor_offset,
            } => {
                assert_eq!(text, "hello");
                assert_eq!(*cursor_offset, 5);
            }
            _ => panic!("expected TextBlock"),
        }
    }

    #[test]
    fn parse_keys_backward_compat() {
        // parse_keys_from_string should still work, just skipping text blocks
        let input = format!("i\x16\x162:1:()hello\x1b");
        let keys = parse_keys_from_string(&input);
        // Should have: i, h, e, l, l, o, Esc (text block filtered out)
        assert_eq!(keys.len(), 7);
    }

    #[test]
    fn parse_entries_empty_text_block() {
        let entries = parse_macro_entries("\x16\x160:0:");
        assert_eq!(entries.len(), 1);
        match &entries[0] {
            MacroEntry::TextBlock {
                text,
                cursor_offset,
            } => {
                assert_eq!(text, "");
                assert_eq!(*cursor_offset, 0);
            }
            _ => panic!("expected TextBlock"),
        }
    }

    #[test]
    fn parse_entries_lone_ctrl_v_not_marker() {
        // A single \x16 is just Ctrl-V, not a text block marker
        let entries = parse_macro_entries("\x16a");
        assert_eq!(entries.len(), 2);
        assert!(matches!(&entries[0], MacroEntry::Key(k) if *k == KeyEvent::ctrl('v')));
        assert!(matches!(&entries[1], MacroEntry::Key(k) if *k == KeyEvent::char('a')));
    }

    #[test]
    fn parse_entries_multiple_text_blocks() {
        // Two text blocks back-to-back: "()" with cursor at 1, "[]" with cursor at 1, then 'x'.
        let input = format!("\x16\x162:1:()\x16\x162:1:[]x");
        let entries = parse_macro_entries(&input);
        assert_eq!(entries.len(), 3);
        assert!(matches!(
            &entries[0],
            MacroEntry::TextBlock { text, cursor_offset }
            if text == "()" && *cursor_offset == 1
        ));
        assert!(matches!(
            &entries[1],
            MacroEntry::TextBlock { text, cursor_offset }
            if text == "[]" && *cursor_offset == 1
        ));
        assert!(matches!(&entries[2], MacroEntry::Key(k) if *k == KeyEvent::char('x')));
    }

    #[test]
    fn parse_entries_text_block_multibyte() {
        // Text block with multi-byte UTF-8 content
        // "ab" in UTF-8 is 6 bytes (each CJK char is 3 bytes)
        let cjk = "\u{4e16}\u{754c}"; // two CJK characters, 6 bytes
        let input = format!("\x16\x166:0:{cjk}");
        let entries = parse_macro_entries(&input);
        assert_eq!(entries.len(), 1);
        match &entries[0] {
            MacroEntry::TextBlock {
                text,
                cursor_offset,
            } => {
                assert_eq!(text, cjk);
                assert_eq!(*cursor_offset, 0);
            }
            _ => panic!("expected TextBlock"),
        }
    }

    // ─── MacroOutput type tests ──────────────────────────────────────────

    #[test]
    fn macro_output_key_equality() {
        let a = MacroOutput::Key(KeyEvent::char('x'));
        let b = MacroOutput::Key(KeyEvent::char('x'));
        assert_eq!(a, b);
    }

    // ─── Text block recording round-trip tests ────────────────────────────

    #[test]
    fn text_block_round_trip_recording() {
        use super::super::recording::append_text_block;

        let mut buf = String::new();
        append_text_block(&mut buf, "()", 1);
        let entries = parse_macro_entries(&buf);
        assert_eq!(entries.len(), 1);
        assert!(
            matches!(
                &entries[0],
                MacroEntry::TextBlock { text, cursor_offset }
                if text == "()" && *cursor_offset == 1
            ),
            "expected TextBlock('()', 1), got {:?}",
            &entries[0]
        );
    }

    #[test]
    fn text_block_round_trip_recording_empty() {
        use super::super::recording::append_text_block;

        let mut buf = String::new();
        append_text_block(&mut buf, "", 0);
        let entries = parse_macro_entries(&buf);
        assert_eq!(entries.len(), 1);
        assert!(matches!(
            &entries[0],
            MacroEntry::TextBlock { text, cursor_offset }
            if text.is_empty() && *cursor_offset == 0
        ));
    }

    #[test]
    fn text_block_round_trip_recording_multibyte() {
        use super::super::recording::append_text_block;

        let content = "\u{4e16}\u{754c}"; // CJK, 6 bytes
        let mut buf = String::new();
        append_text_block(&mut buf, content, 3);
        let entries = parse_macro_entries(&buf);
        assert_eq!(entries.len(), 1);
        assert!(matches!(
            &entries[0],
            MacroEntry::TextBlock { text, cursor_offset }
            if text == content && *cursor_offset == 3
        ));
    }

    #[test]
    fn text_block_round_trip_with_colons() {
        use super::super::recording::append_text_block;

        let mut buf = String::new();
        append_text_block(&mut buf, "a:b:c", 2);
        let entries = parse_macro_entries(&buf);
        assert_eq!(entries.len(), 1);
        assert!(matches!(
            &entries[0],
            MacroEntry::TextBlock { text, cursor_offset }
            if text == "a:b:c" && *cursor_offset == 2
        ));
    }

    #[test]
    fn text_block_round_trip_mixed_with_keys() {
        use super::super::recording::append_text_block;

        let mut buf = String::new();
        buf.push('i'); // key: 'i'
        append_text_block(&mut buf, "()", 1);
        buf.push('\x1b'); // key: Esc
        let entries = parse_macro_entries(&buf);
        assert_eq!(entries.len(), 3);
        assert!(matches!(&entries[0], MacroEntry::Key(k) if *k == KeyEvent::char('i')));
        assert!(matches!(
            &entries[1],
            MacroEntry::TextBlock { text, cursor_offset }
            if text == "()" && *cursor_offset == 1
        ));
        assert!(matches!(&entries[2], MacroEntry::Key(k) if *k == KeyEvent::escape()));
    }

    // ─── pump_macro_key returns MacroOutput tests ─────────────────────────

    fn insert_key() -> MacroOutput {
        MacroOutput::Key(KeyEvent::new(
            crate::keymap::Key::Insert,
            crate::keymap::Modifiers::NONE,
        ))
    }

    fn edit_stroke(text: &str, cursor: u32) -> ReplayStroke {
        ReplayStroke::MacroEdit(MacroEdit {
            text: text.into(),
            cursor,
            ..MacroEdit::default()
        })
    }

    fn engine_with_frame(
        register: char,
        entries: Vec<MacroEntry>,
        repeats: u32,
    ) -> super::super::VimEngine {
        let mut engine = super::super::VimEngine::new();
        engine
            .state
            .macros_mut()
            .begin_replay(crate::primitives::RegisterName::new(register).unwrap())
            .expect("begin_replay should succeed");
        engine.typeahead.macro_stack.push(MacroFrame {
            entries,
            cursor: 0,
            remaining_repeats: NonZeroU32::new(repeats).unwrap(),
            tags: crate::primitives::Tags::new(),
            after: Vec::new(),
        });
        engine
    }

    #[test]
    fn pump_gives_a_text_block_as_an_edit() {
        let mut engine = engine_with_frame(
            'a',
            vec![MacroEntry::TextBlock {
                text: "()".to_string(),
                cursor_offset: 1,
            }],
            1,
        );
        assert_eq!(engine.pump_macro_key(), Some(insert_key()));
        assert_eq!(
            engine.typeahead.last_drained_stroke,
            Some(Box::new(edit_stroke("()", 1)))
        );
        assert_eq!(engine.pump_macro_key(), None);
    }

    #[test]
    fn pump_gives_keys_and_text_blocks_in_order() {
        let mut engine = engine_with_frame(
            'b',
            vec![
                MacroEntry::Key(KeyEvent::char('i')),
                MacroEntry::TextBlock {
                    text: "hello".to_string(),
                    cursor_offset: 5,
                },
                MacroEntry::Key(KeyEvent::escape()),
            ],
            1,
        );
        assert_eq!(
            engine.pump_macro_key(),
            Some(MacroOutput::Key(KeyEvent::char('i')))
        );
        assert_eq!(engine.pump_macro_key(), Some(insert_key()));
        assert_eq!(
            engine.typeahead.last_drained_stroke,
            Some(Box::new(edit_stroke("hello", 5)))
        );
        assert_eq!(
            engine.pump_macro_key(),
            Some(MacroOutput::Key(KeyEvent::escape()))
        );
        assert_eq!(engine.pump_macro_key(), None);
    }

    #[test]
    fn pump_text_block_with_repeats() {
        let mut engine = engine_with_frame(
            'c',
            vec![MacroEntry::TextBlock {
                text: "x".to_string(),
                cursor_offset: 1,
            }],
            3,
        );
        for _ in 0..3 {
            assert_eq!(engine.pump_macro_key(), Some(insert_key()));
            assert_eq!(
                engine.typeahead.last_drained_stroke.take(),
                Some(Box::new(edit_stroke("x", 1)))
            );
        }
        assert_eq!(engine.pump_macro_key(), None);
    }

    #[test]
    fn pump_gives_an_edit_with_its_jump() {
        let mut engine =
            engine_with_frame('d', parse_macro_entries("\x16\x16e-2:3:1:1:2:\u{e9}b"), 1);
        assert_eq!(engine.pump_macro_key(), Some(insert_key()));
        assert_eq!(
            engine.typeahead.last_drained_stroke,
            Some(Box::new(ReplayStroke::MacroEdit(MacroEdit {
                jump: TextMove::chars(-2),
                back: 3,
                back_lines: 0,
                forward: 1,
                forward_lines: 0,
                text: "\u{e9}".into(),
                cursor: 1,
            })))
        );
        assert_eq!(
            engine.pump_macro_key(),
            Some(MacroOutput::Key(KeyEvent::char('b')))
        );
    }

    // ─── Escapes ─────────────────────────────────────────────────────────

    #[test]
    fn edit_entries_round_trip() {
        use super::super::recording::append_edit;
        for (back_lines, forward_lines) in [(0, 0), (2, 0), (0, 1), (12, 3)] {
            let edit = MacroEdit {
                jump: TextMove::chars(-4),
                back: 3,
                back_lines,
                forward: 0,
                forward_lines,
                text: "a:b\u{16}\u{16}".into(),
                cursor: 2,
            };
            let mut buf = String::from("x");
            append_edit(&mut buf, &edit);
            buf.push('y');
            assert_eq!(
                parse_macro_entries(&buf),
                [
                    MacroEntry::Key(KeyEvent::char('x')),
                    MacroEntry::Edit(edit),
                    MacroEntry::Key(KeyEvent::char('y')),
                ]
            );
        }
    }

    /// The entries v0.11.0-rc.5 wrote, where a jump took the cursor to the
    /// caret and the selection was counted from there.
    #[test]
    fn older_selected_entries_are_read() {
        for (old, to, caret_moves, key, beyond) in [
            ("s-3:a3:1:Z", "-3", true, KeyEvent::char('Z'), false),
            ("s2:B2:5:<Tab>", "2", true, KeyEvent::tab(), true),
            ("s0:b4:1:Z", "-4", false, KeyEvent::char('Z'), false),
        ] {
            assert_eq!(
                parse_macro_entries(&format!("\x16\x16{old}")),
                [MacroEntry::Selected(MacroSelected {
                    to: TextMove::parse(to).unwrap(),
                    caret_moves,
                    key,
                    beyond,
                })]
            );
        }
    }

    /// Typed U+0016 characters with no modifier are recorded as keys too:
    /// none of the entries can be made by typing them.
    #[test]
    fn typed_ctrl_v_characters_make_no_entry() {
        use super::super::recording::record_key;
        for tail in ["s0:b1:1:x", "s$:t:1:x", "e0:1:0:0:1:Z", "2:1:()"] {
            let typed: Vec<KeyEvent> = ['\u{16}', '\u{16}']
                .into_iter()
                .chain(tail.chars())
                .map(KeyEvent::char)
                .collect();
            let mut buf = String::new();
            for key in &typed {
                assert!(record_key(&mut buf, *key));
            }
            let entries = parse_macro_entries(&buf);
            assert!(
                entries.iter().all(|e| matches!(e, MacroEntry::Key(_))),
                "{buf:?}: {entries:?}"
            );
            let mut replayed = vec![KeyEvent::ctrl('v'), KeyEvent::ctrl('v')];
            replayed.extend(tail.chars().map(KeyEvent::char));
            assert_eq!(parse_keys_from_string(&buf), replayed, "{buf:?}");
        }
    }

    #[test]
    fn selected_entries_round_trip() {
        use super::super::recording::append_selected;
        let keys = [
            KeyEvent::char('('),
            KeyEvent::char('<'),
            KeyEvent::char(':'),
            KeyEvent::char('\u{e9}'),
            KeyEvent::tab(),
            KeyEvent::new(crate::keymap::Key::Tab, crate::keymap::Modifiers::SHIFT),
            KeyEvent::enter(),
            KeyEvent::backspace(),
        ];
        for key in keys {
            for (to, caret_moves, beyond) in [
                ("-3", true, false),
                ("12", false, false),
                ("$", true, true),
                ("-1j^", false, true),
            ] {
                let entry = MacroSelected {
                    to: TextMove::parse(to).unwrap(),
                    caret_moves,
                    key,
                    beyond,
                };
                let mut buf = String::from("x");
                append_selected(&mut buf, &entry);
                buf.push('y');
                assert_eq!(
                    parse_macro_entries(&buf),
                    [
                        MacroEntry::Key(KeyEvent::char('x')),
                        MacroEntry::Selected(entry),
                        MacroEntry::Key(KeyEvent::char('y')),
                    ],
                    "{buf:?}"
                );
                assert_eq!(
                    parse_keys_from_string(&buf),
                    [KeyEvent::char('x'), KeyEvent::char('y')]
                );
            }
        }
    }

    /// A Ctrl-V key before a text block stays a key.
    #[test]
    fn a_third_ctrl_v_is_a_key() {
        let entries = parse_macro_entries("\x16\x16\x162:1:()");
        assert_eq!(
            entries,
            [
                MacroEntry::Key(KeyEvent::ctrl('v')),
                MacroEntry::TextBlock {
                    text: "()".into(),
                    cursor_offset: 1
                },
            ]
        );
    }

    /// Two Ctrl-V keys are recorded so that they replay as keys, not as a
    /// text block.
    #[test]
    fn two_ctrl_v_keys_record_as_keys() {
        use super::super::recording::record_key;
        let mut buf = String::new();
        for key in [
            KeyEvent::char('i'),
            KeyEvent::ctrl('v'),
            KeyEvent::ctrl('v'),
            KeyEvent::char('1'),
            KeyEvent::char(':'),
        ] {
            assert!(record_key(&mut buf, key));
        }
        assert_eq!(buf, "i\x16<C-v>1:");
        assert_eq!(
            parse_keys_from_string(&buf),
            [
                KeyEvent::char('i'),
                KeyEvent::ctrl('v'),
                KeyEvent::ctrl('v'),
                KeyEvent::char('1'),
                KeyEvent::char(':'),
            ]
        );
    }

    #[test]
    fn key_names_used_by_the_escapes_parse() {
        assert_eq!(
            KeyEvent::from_vim_notation("<lt>"),
            Some(KeyEvent::char('<'))
        );
        assert_eq!(
            KeyEvent::from_vim_notation("<C-v>"),
            Some(KeyEvent::ctrl('v'))
        );
    }

    // ─── @. (LAST_INSERT register as macro) tests ────────────────────────

    #[test]
    fn resolve_dot_register_reads_last_inserted_text() {
        let mut state = VimState::default();
        let options = crate::primitives::VimOptions::default();

        // Store "hello" as the last inserted text
        state.store_last_inserted_text("hello");

        // Resolve the `.` register for macro playback
        let result = resolve_and_parse_macro(&mut state, RegisterName::LAST_INSERT, &options);
        let entries = result
            .expect("should not error")
            .expect("should have entries");

        // "hello" → 5 key entries: h, e, l, l, o
        assert_eq!(entries.len(), 5);
        assert_eq!(entries[0], MacroEntry::Key(KeyEvent::char('h')));
        assert_eq!(entries[1], MacroEntry::Key(KeyEvent::char('e')));
        assert_eq!(entries[2], MacroEntry::Key(KeyEvent::char('l')));
        assert_eq!(entries[3], MacroEntry::Key(KeyEvent::char('l')));
        assert_eq!(entries[4], MacroEntry::Key(KeyEvent::char('o')));

        // Clean up replay depth
        state.macros_mut().end_replay();
    }

    #[test]
    fn resolve_dot_register_empty_returns_none() {
        let mut state = VimState::default();
        let options = crate::primitives::VimOptions::default();

        // Empty last inserted text
        state.store_last_inserted_text("");

        let result = resolve_and_parse_macro(&mut state, RegisterName::LAST_INSERT, &options);
        assert!(
            result.expect("should not error").is_none(),
            "empty dot register should return None"
        );
    }
}
