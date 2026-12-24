//! Replays typed by the host: the request a drained Insert key ends with,
//! the host's answer, and the characters put back in the typeahead after an
//! abbreviation or a `'textwidth'` break (Vim map.c `check_abbr()` puts the
//! typed character back with `ins_typebuf()`).

use super::insert_redo::{ReplayStroke, SelectedKey};
use super::typeahead::{TypeaheadEntry, TypeaheadFlags};
use super::{Response, VimEngine};
use crate::document::Document;
use crate::effects::{Effect, Effects};
use crate::execution::context::{InputContext, Validated};
use crate::execution::{ExternalEdit, ExternalEditKind, HostTypeOutcome, HostTypeRequest};
use crate::grammar::{Command, GrammarResult, InsertKind, Parser};
use crate::keymap::{Handler, Key, KeyClaim, KeyEvent, MappingMode, Modifiers};
use crate::primitives::{Mode, Offset, Range};
use crate::state::{InsertState, InsertStroke, SelectionEnd};

/// A host-typing request waiting for the host's answer.
#[derive(Debug, Clone)]
pub(super) struct PendingHostType {
    request: HostTypeRequest,
    /// The key as it reached Insert mode.
    key: KeyEvent,
    flags: TypeaheadFlags,
    tags: crate::primitives::Tags,
    /// What a key over a selection records.
    selected: Option<SelectedKey>,
}

/// The keys a host that types answers for itself: printable characters,
/// `<BS>`, `<Tab>`, `<S-Tab>` and every key Insert mode does not act on.
/// Enter, `<Del>` and the caret keys stay with the engine.
fn host_typing_class(key: &KeyEvent) -> bool {
    if host_only(key) {
        return true;
    }
    match key.key() {
        Key::Char(_) => {
            super::key_claim::typed_char(key).is_some_and(|c| c >= ' ' && c != '\u{7f}')
        }
        Key::Backspace | Key::Tab => (key.modifiers() & !Modifiers::SHIFT).is_empty(),
        _ => false,
    }
}

/// Whether only the host has a rule for the key in Insert mode, as for
/// `<C-BS>`.
fn host_only(key: &KeyEvent) -> bool {
    let pseudo = matches!(
        key.key(),
        Key::Leader
            | Key::LocalLeader
            | Key::Plug(_)
            | Key::Action(_)
            | Key::Cmd
            | Key::PasteStart
            | Key::PasteEnd
    );
    !pseudo && !super::key_claim::insert_acts(key)
}

/// The key the host is asked to type: `<S-BS>` types as `<BS>`.
fn canonical(key: KeyEvent) -> KeyEvent {
    if key.key() == Key::Backspace && key.modifiers() == Modifiers::SHIFT {
        KeyEvent::new(Key::Backspace, Modifiers::NONE)
    } else {
        key
    }
}

fn char_count(s: &str) -> u32 {
    u32::try_from(s.chars().count()).unwrap_or(u32::MAX)
}

impl VimEngine {
    /// Whether the host types `key` when a replay reaches it: its live
    /// route is the host's. The same claim as a live key, without the
    /// mapping it already went through: Insert mode with a host that types,
    /// one cursor, no Visual-block insert or paste, and no
    /// `:sethandler <key> i:vim`. An abbreviation or `'textwidth'` break
    /// the key would cause is decided by the caller.
    pub(super) fn host_types_in_replay(&self, key: KeyEvent) -> bool {
        !self.fork_active && self.host_would_type(key)
    }

    /// [`host_types_in_replay`](Self::host_types_in_replay) outside a
    /// shadow replay.
    pub(super) fn host_would_type(&self, key: KeyEvent) -> bool {
        self.host_typing
            && self.native_insert
            && self.state.mode() == Mode::Insert
            && host_typing_class(&key)
            && MappingMode::from_mode(Mode::Insert)
                .is_none_or(|mm| self.handler_map.explicit(key, mm) != Some(Handler::Vim))
            && self.host_typing_claim(key, false, None) == KeyClaim::Host
    }

    /// The step before the engine types `command` for `key` in Insert mode
    /// with a host that types replays. `Some` when the engine's work on the
    /// key ends here: a host-typing request, or the engine's part of an
    /// abbreviation or a `'textwidth'` break with the character put back.
    pub(super) fn host_typing_step<D: Document>(
        &mut self,
        command: &Command,
        key: KeyEvent,
        ctx: &InputContext<'_, D, Validated>,
    ) -> Option<Response> {
        let flags = self.typeahead.key_flags;
        if self.fork_active {
            return self.leave_fork_for_host(command, key, flags);
        }
        if flags.contains(TypeaheadFlags::ENGINE_TYPES) || !self.host_types_in_replay(key) {
            return None;
        }
        // The key's own meaning, not the last key of `<C-v>x` or `<C-k>ab`.
        if !matches!(Parser::insert_key(&key), GrammarResult::Execute(ref c) if c == command) {
            return None;
        }
        if !self.typed_edit_reaches_session() {
            return None;
        }
        let (text, cursor) = (ctx.doc().text(), ctx.cursor_offset().get());
        if let Command::Insert(InsertKind::Char { char }) = *command {
            if let Some(response) = self.requeue_after_abbreviation(char, key, text, cursor) {
                return Some(response);
            }
            Self::sync_insert_start(
                &mut self.state,
                self.resolved_options.tabstop(),
                text,
                cursor,
            );
            if let Some(response) = self.requeue_after_format(char, key, text, cursor) {
                return Some(response);
            }
        }
        if !self.typeahead.key_drained {
            // The host gave the key up to a wait that it ended: it goes back
            // for the host to type (edit.c `edit()`, `vungetc()`).
            let held = self.state.insert_state()?.record().held();
            if !super::insert_redo::ends_with_the_next_key(held) {
                return None;
            }
            self.put_back(key, flags);
            return Some(Response::consumed_empty());
        }
        Some(self.ask_host(key, flags))
    }

    /// Ask the host to type `key` at the caret.
    fn ask_host(&mut self, key: KeyEvent, flags: TypeaheadFlags) -> Response {
        let request = HostTypeRequest::Key(canonical(key));
        debug!(target: "vim::engine::host_typing", "host types {key:?}");
        self.pending_host_type = Some(PendingHostType {
            request: request.clone(),
            key,
            flags,
            tags: self.run_tags.key.clone(),
            selected: None,
        });
        let mut response = Response::consumed_empty();
        response.host_type = Some(request);
        response
    }

    /// A replayed key Insert mode does not act on (`<C-BS>`), where the
    /// host types: the host is asked to type it again, and a host that
    /// cannot, or may not as `:sethandler` gives the key to Vim, stops the
    /// replay of a recording; a mapping goes on.
    pub(super) fn host_only_step(&mut self, key: KeyEvent) -> Option<Response> {
        let mode = self.state.mode();
        if !self.typeahead.key_drained
            || !self.native_insert
            || !(mode.is_insert() || mode.is_replace())
            || !host_only(&key)
        {
            return None;
        }
        let flags = self.typeahead.key_flags;
        let asks = !flags.contains(TypeaheadFlags::ENGINE_TYPES)
            && self.host_would_type(key)
            && self.typed_edit_reaches_session();
        if !asks {
            return Some(self.host_only_untyped(flags, key));
        }
        if self.fork_active {
            return Some(self.put_back_for_host(key, flags));
        }
        Some(self.ask_host(key, flags))
    }

    /// The host did not type a key only it has. The keys a recording holds
    /// were typed for what that key did, so their replay stops. A mapping's
    /// keys go on without it: Vim, where no key is without a rule, goes on
    /// too (edit.c `insert_special()` inserts the key's name).
    fn host_only_untyped(&mut self, flags: TypeaheadFlags, key: KeyEvent) -> Response {
        if flags.recorded() {
            self.stop_replay_for_host(flags, key)
        } else {
            Response::consumed_empty()
        }
    }

    /// A shadow replay reaching a key the host would type: the fork has no
    /// host to ask, so the key goes back to the typeahead and the response
    /// names it, which ends the shadow replay; the host's drain asks for
    /// it next.
    fn leave_fork_for_host(
        &mut self,
        command: &Command,
        key: KeyEvent,
        flags: TypeaheadFlags,
    ) -> Option<Response> {
        let own_meaning =
            matches!(Parser::insert_key(&key), GrammarResult::Execute(ref c) if c == command);
        if flags.contains(TypeaheadFlags::ENGINE_TYPES)
            || !self.typeahead.key_drained
            || !own_meaning
            || !self.host_would_type(key)
            || !self.typed_edit_reaches_session()
        {
            return None;
        }
        Some(self.put_back_for_host(key, flags))
    }

    /// Put `key` back and end the shadow replay with a response that names
    /// it.
    fn put_back_for_host(&mut self, key: KeyEvent, flags: TypeaheadFlags) -> Response {
        self.put_back(key, flags);
        let mut response = Response::consumed_empty();
        response.host_type = Some(HostTypeRequest::Key(canonical(key)));
        response
    }

    /// A shadow replay reaching a key over a selection the host would type:
    /// as [`leave_fork_for_host`](Self::leave_fork_for_host).
    pub(super) fn leave_fork_for_selected(
        &mut self,
        stroke: &ReplayStroke,
        key: KeyEvent,
        flags: TypeaheadFlags,
    ) -> Option<Response> {
        let selected = matches!(
            stroke,
            ReplayStroke::MacroSelected(_) | ReplayStroke::Record(InsertStroke::Selected { .. })
        );
        if !selected
            || flags.contains(TypeaheadFlags::ENGINE_TYPES)
            || !self.host_would_type(key)
            || !self.typed_edit_reaches_session()
        {
            return None;
        }
        self.typeahead.buffer.inject_front([TypeaheadEntry {
            key,
            flags,
            tags: self.run_tags.key.clone(),
            stroke: Some(Box::new(stroke.clone())),
        }]);
        let mut response = Response::consumed_empty();
        response.host_type = Some(HostTypeRequest::Key(canonical(key)));
        Some(response)
    }

    /// A key typed over a selection in a replay: the host selects and types
    /// it, when the key's live route is the host's.
    pub(super) fn host_types_selected(
        &mut self,
        other_end: SelectionEnd,
        typed: SelectedKey,
        flags: TypeaheadFlags,
    ) -> Option<Response> {
        if flags.contains(TypeaheadFlags::ENGINE_TYPES)
            || !self.host_types_in_replay(typed.key)
            || !self.typed_edit_reaches_session()
        {
            return None;
        }
        let request = HostTypeRequest::Selected {
            other_end,
            key: canonical(typed.key),
        };
        self.pending_host_type = Some(PendingHostType {
            request: request.clone(),
            key: typed.key,
            flags,
            tags: crate::primitives::Tags::new(),
            selected: Some(typed),
        });
        let mut response = Response::consumed_empty();
        response.host_type = Some(request);
        Some(response)
    }

    /// Finish a key the engine asked the host to type, with the host's
    /// answer.
    ///
    /// [`HostTypeOutcome::Typed`]: the edit is reconciled as typed (marks,
    /// undo, the Insert record), as [`reconcile_typed_edit`](Self::reconcile_typed_edit)
    /// does; the response carries no text or caret effect.
    /// [`HostTypeOutcome::Unsupported`]: the key goes back to the front of
    /// the typeahead for the engine to type; a key Insert mode does not act
    /// on stops the replay as a rejected one does, or is left out when a
    /// mapping or `:normal` holds it.
    /// [`HostTypeOutcome::Rejected`]: the pending keys are dropped and the
    /// response shows why.
    ///
    /// Answer before the next [`process`](Self::process): a key processed
    /// while the request waits sends the waiting key back for the engine to
    /// type, as `Unsupported` does, and runs after it. Without a request
    /// waiting (none raised, already answered, or after [`reset`](Self::reset)),
    /// nothing happens.
    pub fn complete_host_typing(&mut self, outcome: HostTypeOutcome) -> Response {
        let Some(pending) = self.pending_host_type.take() else {
            return Response::ignored();
        };
        let record = !pending
            .flags
            .intersects(TypeaheadFlags::REDO | TypeaheadFlags::RETRACT);
        match outcome {
            HostTypeOutcome::Typed(edit) => {
                let edit = ExternalEdit {
                    kind: ExternalEditKind::Typed,
                    ..edit
                };
                if !self.typed_edit_reaches_session() {
                    return self.apply_external_edit(edit);
                }
                let key = pending.request.key();
                if record {
                    self.typeahead.stroke_note = pending.selected.map(SelectedKey::stroke);
                }
                self.apply_typed_edit(&edit, Some(key), true, record, None)
            }
            HostTypeOutcome::Unsupported
                if pending.selected.is_none() && host_only(&pending.key) =>
            {
                self.host_only_untyped(pending.flags, pending.key)
            }
            HostTypeOutcome::Unsupported => {
                let flags = (pending.flags.put_back() - TypeaheadFlags::REMAPPABLE)
                    | TypeaheadFlags::NOREMAP
                    | TypeaheadFlags::ENGINE_TYPES;
                let mut entry = TypeaheadEntry::tagged(pending.key, flags, pending.tags);
                if let (HostTypeRequest::Selected { other_end, .. }, Some(typed)) =
                    (pending.request, pending.selected)
                {
                    entry.stroke = Some(Box::new(ReplayStroke::HandedBack(other_end, typed)));
                }
                self.typeahead.buffer.inject_front([entry]);
                Response::consumed_empty()
            }
            HostTypeOutcome::Rejected => {
                let name = pending.request.key().to_vim_notation();
                self.stop_replay(
                    pending.flags,
                    format!("Replay stopped: the host did not type {name}"),
                )
            }
        }
    }

    /// Stop the replay a key of which cannot be typed, with `message`.
    pub(super) fn stop_replay(&mut self, flags: TypeaheadFlags, message: String) -> Response {
        // A replay that opened the Insert leaves it as its `<Esc>`
        // would; one that started in Insert stays there.
        let leave = self.state.mode().is_insert()
            && (flags.contains(TypeaheadFlags::REDO) || self.typeahead.insert_opened_by_replay);
        if leave {
            // A macro's undo merge ends after the `<Esc>`, when the
            // drain finds no key, so the Insert is one undo step.
            self.drop_pending_keys();
            // The `<Esc>` ends the replay: no count round after it.
            if let Some(is) = self.state.insert_state_mut() {
                is.drop_count();
            }
            let entry = if flags.contains(TypeaheadFlags::REDO) {
                TypeaheadEntry::stroke(InsertStroke::Key(KeyEvent::escape()), TypeaheadFlags::REDO)
            } else {
                TypeaheadEntry::tagged(
                    KeyEvent::escape(),
                    TypeaheadFlags::NOREMAP,
                    crate::primitives::Tags::new(),
                )
            };
            self.typeahead.buffer.inject_front([entry]);
        } else {
            self.abort_replay();
        }
        let mut response = Response::consumed_empty();
        response.effects.push(Effect::show_warning(message));
        response
    }

    /// A key that arrives while a request waits: the waiting key goes back
    /// for the engine to type, as for [`HostTypeOutcome::Unsupported`], and
    /// `key` runs after it, a typed key with the keys held for the host.
    pub(super) fn requeue_behind_host_request(&mut self, key: KeyEvent) -> Option<Response> {
        let pending = self.pending_host_type.as_ref()?;
        let stops =
            pending.selected.is_none() && host_only(&pending.key) && pending.flags.recorded();
        debug!(target: "vim::engine::host_typing", "{key:?} came before the host's answer");
        let flags = std::mem::take(&mut self.typeahead.last_drained_flags);
        // A replay that stops drops its keys, but not one typed since.
        let stopped = stops.then(|| self.complete_host_typing(HostTypeOutcome::Unsupported));
        if stops && !flags.is_empty() {
            return stopped;
        }
        if flags.is_empty() {
            if self.host.held_keys.len() < super::typeahead::MAX_TYPEAHEAD_LEN {
                self.host.held_keys.push_back(key);
            }
        } else {
            let entry = TypeaheadEntry {
                key,
                flags,
                tags: std::mem::take(&mut self.typeahead.last_drained_tags),
                stroke: self.typeahead.last_drained_stroke.take(),
            };
            self.typeahead.buffer.inject_front([entry]);
        }
        if stopped.is_some() {
            return stopped;
        }
        let _ = self.complete_host_typing(HostTypeOutcome::Unsupported);
        Some(Response::consumed_empty())
    }

    /// Vim map.c `check_abbr()`: the word before the cursor is replaced by
    /// the abbreviation, and the character that completed it goes back to
    /// the typeahead to be typed after it, expanding nothing.
    fn requeue_after_abbreviation(
        &mut self,
        c: char,
        key: KeyEvent,
        text: &str,
        cursor: usize,
    ) -> Option<Response> {
        let flags = self.typeahead.key_flags;
        if self.abbrev_table.is_empty()
            || flags.intersects(TypeaheadFlags::NO_ABBREV | TypeaheadFlags::STUFFED)
        {
            return None;
        }
        let typed = crate::VimString::from(self.state.insert_state()?.accumulated_text());
        let (delete_count, replacement) = self.abbreviation_before(c, &typed, text, cursor)?;
        let word_start = cursor.checked_sub(delete_count)?;
        let word = text.get(word_start..cursor)?;
        let back = char_count(word);
        let edit = ExternalEdit::new(
            Range::new(Offset::new(word_start), Offset::new(cursor)),
            &replacement,
            Offset::new(word_start + replacement.len()),
            ExternalEditKind::Typed,
        );
        let response = self.apply_typed_edit(&edit, None, false, false, Some(text));
        self.typeahead.stroke_note = Some(InsertStroke::Edit {
            back,
            forward: 0,
            back_lines: 0,
            forward_lines: 0,
            cursor: char_count(&replacement),
            text: replacement,
        });
        self.put_back(key, flags | TypeaheadFlags::NO_ABBREV);
        Some(response)
    }

    /// A character past `'textwidth'`: the engine breaks the line as Vim's
    /// `internal_format()` does before the character goes in, then the
    /// character goes back to the typeahead to be typed at the new caret.
    fn requeue_after_format(
        &mut self,
        c: char,
        key: KeyEvent,
        text: &str,
        cursor: usize,
    ) -> Option<Response> {
        let flags = self.typeahead.key_flags;
        if flags.contains(TypeaheadFlags::FORMATTED)
            || self.state.insert_state().is_some_and(InsertState::pasting)
            || !self.would_format(key, text, cursor)
        {
            return None;
        }
        let policy =
            crate::commands::insert::wrap::FormatPolicy::from_options(&self.resolved_options);
        let mut buf = [0u8; 4];
        let typed: &str = c.encode_utf8(&mut buf);
        let mut effects = Effects::new();
        effects.push(Effect::Insert {
            offset: Offset::new(cursor),
            text: typed.into(),
        });
        effects.push(Effect::SetCursor {
            offset: Offset::new(cursor + typed.len()),
        });
        let mut start = self
            .state
            .insert_state()
            .and_then(InsertState::insert_start);
        if !crate::commands::insert::wrap::format_typed_char(
            &mut effects,
            text,
            cursor,
            false,
            &policy,
            start.as_mut(),
        ) {
            return None;
        }
        let post = super::edited_text::EditedText::new(text, effects.as_slice(), false)?;
        let caret = effects.as_slice().iter().rev().find_map(|e| match e {
            Effect::SetCursor { offset } => Some(offset.get()),
            _ => None,
        })?;
        let char_start = caret.checked_sub(typed.len())?;
        if post.slice(char_start, caret).as_deref() != Some(typed) {
            return None;
        }
        // The text the break leaves, without the character: one copy.
        self.whole_text_copies += 1;
        let mut target = String::with_capacity(post.len() - typed.len());
        post.push_slice(&mut target, 0, char_start)?;
        post.push_slice(&mut target, caret, post.len())?;
        let edit = text_diff(text, &target, char_start)?;
        let response = self.apply_typed_edit(&edit, None, false, false, Some(text));
        if let (Some(start), Some(is)) = (start, self.state.insert_state_mut()) {
            is.set_insert_start(start);
        }
        self.typeahead.skip_stroke = true;
        self.put_back(key, flags | TypeaheadFlags::FORMATTED);
        Some(response)
    }

    /// Put `key` back at the front of the typeahead, not remapped and not
    /// typed again.
    fn put_back(&mut self, key: KeyEvent, flags: TypeaheadFlags) {
        let flags = (flags.put_back() - TypeaheadFlags::REMAPPABLE) | TypeaheadFlags::NOREMAP;
        let tags = self.run_tags.key.clone();
        self.typeahead
            .buffer
            .inject_front([TypeaheadEntry::tagged(key, flags, tags)]);
    }
}

/// The one replacement that turns `old` into `new`, with the caret at
/// `caret` in `new`.
fn text_diff(old: &str, new: &str, caret: usize) -> Option<ExternalEdit> {
    let mut prefix = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(prefix) || !new.is_char_boundary(prefix) {
        prefix -= 1;
    }
    let max_suffix = old.len().min(new.len()) - prefix;
    let mut suffix = old
        .bytes()
        .rev()
        .zip(new.bytes().rev())
        .take_while(|(a, b)| a == b)
        .count()
        .min(max_suffix);
    while !old.is_char_boundary(old.len() - suffix) || !new.is_char_boundary(new.len() - suffix) {
        suffix -= 1;
    }
    let inserted = new.get(prefix..new.len() - suffix)?;
    Some(ExternalEdit::new(
        Range::new(Offset::new(prefix), Offset::new(old.len() - suffix)),
        inserted,
        Offset::new(caret),
        ExternalEditKind::Typed,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_diff_is_one_replacement() {
        let edit = text_diff("ab cd ef", "ab cd\nef", 6);
        assert_eq!(
            edit.map(|e| (e.deleted, e.inserted)),
            Some((
                Range::new(Offset::new(5), Offset::new(6)),
                crate::VimString::from("\n")
            ))
        );
    }

    #[test]
    fn typing_keys_are_printables_backspace_tab_and_the_hosts_own() {
        for key in [
            KeyEvent::char('a'),
            KeyEvent::char('('),
            KeyEvent::char('\u{e9}'),
            KeyEvent::backspace(),
            KeyEvent::new(Key::Backspace, Modifiers::SHIFT),
            KeyEvent::tab(),
            KeyEvent::new(Key::Tab, Modifiers::SHIFT),
            KeyEvent::new(Key::Backspace, Modifiers::CTRL),
            KeyEvent::new(Key::Enter, Modifiers::CTRL | Modifiers::SHIFT),
            KeyEvent::new(Key::Char('k'), Modifiers::CTRL | Modifiers::SHIFT),
        ] {
            assert!(host_typing_class(&key), "{key:?}");
        }
        for key in [
            KeyEvent::enter(),
            KeyEvent::ctrl('h'),
            KeyEvent::new(Key::Delete, Modifiers::NONE),
            KeyEvent::new(Key::Home, Modifiers::NONE),
            KeyEvent::new(Key::Plug(1), Modifiers::NONE),
        ] {
            assert!(!host_typing_class(&key), "{key:?}");
        }
    }
}
