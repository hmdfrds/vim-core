//! Insert mapping prefixes the host types at once and the engine takes back
//! when the mapping completes.
//!
//! With `inoremap jk <Esc>`, the host types `j` and notes it. The engine
//! keeps `j` pending in its mapping matcher and holds the strokes of its
//! edit aside. If `k` follows, the typed text is removed inside the Insert
//! undo group and the mapping runs; if anything else follows, the strokes
//! join the Insert record and `j` stays as typed.

use super::typeahead::{TypeaheadEntry, TypeaheadFlags};
use super::{Response, VimEngine};
use crate::execution::ExternalEdit;
use crate::keymap::{is_vim_insert_key, KeyClaim, KeyEvent, MappingMode, TrieLookup};
use crate::primitives::{MarkName, Mode, Range, Tags};
use crate::state::InsertStroke;
use crate::VimString;

/// A host-typed prefix waiting for the rest of its mapping.
#[derive(Debug, Clone)]
pub(in crate::execution::engine) struct HostPrefix {
    /// The last noted key, until its edit is reconciled.
    awaiting: Option<KeyEvent>,
    /// What the engine can take back. `None` once the typed text is part of
    /// the session for good: the keys stay pending, but a completed mapping
    /// runs after the text.
    typed: Option<Provisional>,
    /// The edit being reconciled is the noted key's own.
    diverting: bool,
    /// The session had changed nothing when the prefix began.
    clean: Option<CleanSession>,
}

/// What a session that has changed nothing leaves, to go back to when the
/// retract leaves it unchanged again.
#[derive(Debug, Clone)]
pub(in crate::execution::engine) struct CleanSession {
    last_change: Option<crate::primitives::Mark>,
    changelist: crate::state::ChangeList,
}

/// The host's text for the prefix, and the strokes it would record.
#[derive(Debug, Clone, Default)]
struct Provisional {
    /// Where the text starts in the document.
    start: Option<usize>,
    /// The text as the host typed it, with what it put after the caret.
    text: VimString,
    strokes: Vec<InsertStroke>,
}

impl VimEngine {
    /// Note that the host types `key`, a [`KeyClaim::Prefix`] key: the
    /// engine keeps it pending for its mapping, and the edit
    /// [`reconcile_typed_edit`](Self::reconcile_typed_edit) then reports for
    /// it is held aside until the prefix resolves.
    ///
    /// Call it when routing the key, before its edit is reconciled: an edit
    /// reconciled first is part of the session for good, so a completed
    /// mapping runs after its text. A macro being recorded records the
    /// key when its edit is reconciled, as for any key the host types.
    ///
    /// Also extends a noted prefix, when
    /// [`resolve_host_prefix`](Self::resolve_host_prefix) gave `Prefix` for
    /// `key`. `false` when `key` is no prefix the host may type now: the
    /// host routes it by [`claim_key`](Self::claim_key).
    pub fn note_host_prefix(&mut self, key: KeyEvent) -> bool {
        self.sync_host_prefix();
        let key = self.apply_langmap_and_normalize(key, true);
        let mode = self.state.mode();
        let fits = match self.typeahead.host_prefix {
            None => self.claim_key(key) == KeyClaim::Prefix,
            Some(_) => self.continues_host_prefix(key),
        };
        if !fits
            || !self
                .typeahead
                .buffer
                .push_host_typed(key, &self.keymap, mode)
        {
            return false;
        }
        if self.typeahead.host_prefix.is_none() {
            let clean = (self.state.undo_tree().has_pending_group()
                && !self.state.undo_tree().pending_has_edits())
            .then(|| CleanSession {
                last_change: self.state.marks().get(MarkName::LAST_CHANGE),
                changelist: self.state.changelist().clone(),
            });
            self.typeahead.host_prefix = Some(HostPrefix {
                awaiting: None,
                typed: Some(Provisional::default()),
                diverting: false,
                clean,
            });
        }
        let Some(prefix) = self.typeahead.host_prefix.as_mut() else {
            return false;
        };
        // The key before never reported an edit: what it typed is unknown.
        if prefix.awaiting.replace(key).is_some() {
            self.settle_host_prefix();
        }
        true
    }

    /// Where `next` goes while the host-typed prefix waits, as
    /// [`claim_key`](Self::claim_key) says without one:
    ///
    /// - `Engine`: `next` completes a mapping or makes the prefix one the
    ///   engine waits on. The host gives `next` to [`process`](Self::process),
    ///   which takes the typed prefix back first, when its text is still
    ///   where it was typed.
    /// - `Prefix`: a longer mapping can still follow. The host types `next`
    ///   and notes it with [`note_host_prefix`](Self::note_host_prefix).
    /// - Otherwise the prefix stays as typed, and the claim is that of
    ///   `next` on its own.
    ///
    /// Without a host-typed prefix this is `claim_key(next)`. Reconcile the
    /// edit of the key before first: an edit the engine has not seen when
    /// `next` reaches [`process`](Self::process) is taken as an edit of the
    /// host's own, which keeps the prefix as typed.
    pub fn resolve_host_prefix(&mut self, next: KeyEvent) -> KeyClaim {
        self.sync_host_prefix();
        if self.typeahead.host_prefix.is_none() {
            return self.claim_key(next);
        }
        let key = self.apply_langmap_and_normalize(next, true);
        if self.handler_map.explicit(key, MappingMode::Insert) == Some(crate::keymap::Handler::Host)
        {
            self.commit_host_prefix();
            return KeyClaim::Host;
        }
        match self.prefix_lookup_with(key) {
            Some(TrieLookup::NoMatch) | None => {
                self.commit_host_prefix();
                self.claim_key(next)
            }
            Some(TrieLookup::Prefix { exact: None }) if self.continues_host_prefix(key) => {
                KeyClaim::Prefix
            }
            Some(_) => KeyClaim::Engine,
        }
    }

    /// Keep the host-typed prefix as typed: its strokes join the Insert
    /// record and the mapping no longer waits. For a key the host routes
    /// elsewhere (its own shortcut, a completion popup key), before the
    /// host leaves the buffer, and for any other way out the host knows of.
    /// Nothing to do without a host-typed prefix.
    ///
    /// Not for a host undo of the prefix: report the undo as an edit
    /// ([`apply_external_edit`](Self::apply_external_edit)), and when it
    /// removes all the typed text the prefix is dropped with nothing of it
    /// recorded. Reported as [`ExternalEditKind::Typed`](crate::execution::ExternalEditKind::Typed),
    /// the undo's deletion is not recorded either, and a session that had
    /// changed nothing before the prefix gets its `'.` mark and changelist
    /// back; another kind keeps the changelist entry of the edit. Committed
    /// first, the text joins the record and the undo's deletion follows it
    /// there.
    pub fn commit_host_prefix(&mut self) {
        if self.typeahead.host_prefix.is_none() {
            return;
        }
        self.settle_host_prefix();
        self.typeahead.host_prefix = None;
        self.typeahead.buffer.drop_pending();
    }

    /// Whether a prefix the host typed waits for the rest of its mapping.
    #[must_use]
    pub const fn has_host_prefix(&self) -> bool {
        self.typeahead.host_prefix.is_some() && self.typeahead.buffer.host_typed() > 0
    }

    /// The matcher dropped its pending keys (a mapping change, a reset): the
    /// typed text stays.
    pub(super) fn sync_host_prefix(&mut self) {
        if self.typeahead.host_prefix.is_some() && self.typeahead.buffer.host_typed() == 0 {
            self.settle_host_prefix();
            self.typeahead.host_prefix = None;
        }
    }

    /// The typed text stays for good: record its strokes.
    fn settle_host_prefix(&mut self) {
        let Some(prefix) = self.typeahead.host_prefix.as_mut() else {
            return;
        };
        if let Some(provisional) = prefix.typed.take() {
            self.record_strokes(provisional.strokes);
        }
    }

    fn record_strokes(&mut self, strokes: Vec<InsertStroke>) {
        for stroke in strokes {
            super::insert_redo::record_insert_stroke(&mut self.state, &mut self.parser, stroke);
        }
    }

    /// The pending keys and `key` looked up in the Insert mappings.
    fn prefix_lookup_with(&self, key: KeyEvent) -> Option<TrieLookup<'_>> {
        let mut keys = self.typeahead.buffer.pending_keys().to_vec();
        keys.push(key);
        let mm = MappingMode::from_mode(self.state.mode())?;
        Some(self.keymap.lookup(mm, &keys))
    }

    /// Whether `keys` start a longer mapping without being one.
    pub(super) fn waits_for_more(&self, keys: &[KeyEvent]) -> bool {
        MappingMode::from_mode(self.state.mode()).is_some_and(|mm| {
            matches!(
                self.keymap.lookup(mm, keys),
                TrieLookup::Prefix { exact: None }
            )
        })
    }

    /// Whether the host may type `key` as the next key of its prefix.
    fn continues_host_prefix(&self, key: KeyEvent) -> bool {
        super::key_claim::typed_char(&key).is_some()
            && !is_vim_insert_key(&key)
            && !self.engine_types()
            && self
                .handler_map
                .explicit(key, MappingMode::Insert)
                .is_none()
            && matches!(
                self.prefix_lookup_with(key),
                Some(TrieLookup::Prefix { exact: None })
            )
    }

    /// A typed edit the host reports for `key`: `true` when it is the noted
    /// prefix key's, which [`Self::apply_typed_edit`] then holds aside.
    pub(super) fn host_prefix_takes_edit(&mut self, edit: &ExternalEdit, key: KeyEvent) -> bool {
        self.sync_host_prefix();
        let caret = self
            .state
            .insert_state()
            .and_then(super::typed_edit::session_caret);
        let key = self.apply_langmap_and_normalize(key, true);
        let Some(prefix) = self.typeahead.host_prefix.as_mut() else {
            return false;
        };
        if prefix.awaiting != Some(key) {
            if self.resolve_host_prefix_by_edit(edit.deleted, &edit.inserted) {
                self.typeahead.retract_clean = None;
            }
            return false;
        }
        prefix.awaiting = None;
        let offset = edit.deleted.start().get();
        let fits = edit.deleted.is_empty()
            && caret == Some(offset)
            && prefix.typed.as_ref().is_some_and(|p| {
                p.start
                    .is_none_or(|start| (start..=start + p.text.len()).contains(&offset))
            });
        if !fits {
            self.settle_host_prefix();
            return true;
        }
        if let Some(p) = prefix.typed.as_mut() {
            let start = *p.start.get_or_insert(offset);
            p.text.insert_str(offset - start, &edit.inserted);
        }
        prefix.diverting = true;
        true
    }

    /// An edit that is not the noted key's: a host undo that removed all the
    /// typed text drops the prefix with its strokes, anything else keeps
    /// the text as typed. `true` when it dropped the prefix: the edit then
    /// joins no record, and a session clean before the prefix is clean
    /// again once [`Self::restore_after_retract`] ran.
    pub(super) fn resolve_host_prefix_by_edit(&mut self, deleted: Range, inserted: &str) -> bool {
        self.sync_host_prefix();
        let Some(prefix) = self.typeahead.host_prefix.as_ref() else {
            return false;
        };
        let removed = prefix.typed.as_ref().is_some_and(|p| {
            p.start.is_some_and(|start| {
                !p.text.is_empty()
                    && inserted.is_empty()
                    && deleted.start().get() <= start
                    && start + p.text.len() <= deleted.end().get()
            })
        });
        if removed {
            self.typeahead.retract_clean = self
                .typeahead
                .host_prefix
                .take()
                .and_then(|prefix| prefix.clean);
            self.typeahead.buffer.drop_pending();
        } else {
            self.commit_host_prefix();
        }
        removed
    }

    /// The host moved its caret while the prefix waits: away from where the
    /// engine has it, or for a cause it cannot tell, the prefix stays as
    /// typed.
    pub(super) fn resolve_host_prefix_by_caret(&mut self, pos: usize, other: bool) {
        self.sync_host_prefix();
        if self.typeahead.host_prefix.is_none() {
            return;
        }
        let caret = self
            .state
            .insert_state()
            .and_then(super::typed_edit::session_caret);
        if other || caret != Some(pos) {
            self.commit_host_prefix();
        }
    }

    /// The mapping timed out: the typed text stays, typed once.
    pub(super) fn settle_host_prefix_for_timeout(&mut self) {
        self.sync_host_prefix();
        if self.typeahead.host_prefix.is_some() {
            self.settle_host_prefix();
            self.typeahead.host_prefix = None;
        }
    }

    /// `key` reaches [`Self::process`] while the host-typed prefix waits.
    ///
    /// When `key` breaks the mapping, the prefix stays as typed and `key`
    /// runs. Otherwise the typed text is taken back first: a stroke that
    /// deletes it runs before `key`, both queued, so the mapping's
    /// right-hand side sees the text without it. When the text is no longer
    /// where it was typed, it stays and the mapping runs after it.
    pub(super) fn host_prefix_meets(
        &mut self,
        key: KeyEvent,
        text: &str,
        caret: usize,
    ) -> Option<Response> {
        self.sync_host_prefix();
        if self.typeahead.host_prefix.is_none() || self.state.mode() != Mode::Insert {
            return None;
        }
        let normalized = self.apply_langmap_and_normalize(key, true);
        if matches!(
            self.prefix_lookup_with(normalized),
            Some(TrieLookup::NoMatch) | None
        ) {
            self.commit_host_prefix();
            return None;
        }
        let prefix = self.typeahead.host_prefix.take()?;
        let provisional = prefix.typed?;
        self.typeahead.retract_clean = None;
        let Some(start) = provisional.start else {
            self.typeahead.buffer.forget_host_typed();
            return None;
        };
        let end = start + provisional.text.len();
        let in_place = text.get(start..end) == Some(provisional.text.as_str())
            && (start..=end).contains(&caret)
            && text.is_char_boundary(caret);
        if !in_place {
            self.record_strokes(provisional.strokes);
            return None;
        }
        let count = |s: &str| u32::try_from(s.chars().count()).unwrap_or(u32::MAX);
        let retract = InsertStroke::Edit {
            back: count(&text[start..caret]),
            forward: count(&text[caret..end]),
            back_lines: 0,
            forward_lines: 0,
            text: VimString::default(),
            cursor: 0,
        };
        self.typeahead.buffer.forget_host_typed();
        self.typeahead.retract_clean = prefix.clean;
        self.typeahead.buffer.inject_front([
            TypeaheadEntry::stroke(retract, TypeaheadFlags::RETRACT),
            TypeaheadEntry::tagged(key, TypeaheadFlags::user_typed(), Tags::new()),
        ]);
        Some(Response::consumed_empty())
    }
}

impl VimEngine {
    /// After the retract: a session that had changed nothing before the
    /// prefix has changed nothing again, so it leaves no undo step, `'.`
    /// mark or changelist entry.
    pub(super) fn restore_after_retract(&mut self) {
        let Some(clean) = self.typeahead.retract_clean.take() else {
            return;
        };
        self.state.undo_tree_mut().forget_pending_edits();
        match clean.last_change {
            Some(mark) => self.state.marks_mut().set(MarkName::LAST_CHANGE, mark),
            None => {
                let _ = self.state.marks_mut().delete(MarkName::LAST_CHANGE);
            }
        }
        *self.state.changelist_mut() = clean.changelist;
    }
}

/// Where a stroke of the edit being reconciled goes instead of the Insert
/// record.
pub(super) fn stroke_sink(prefix: &mut Option<HostPrefix>) -> Option<&mut Vec<InsertStroke>> {
    let prefix = prefix.as_mut()?;
    if !std::mem::take(&mut prefix.diverting) {
        return None;
    }
    prefix.typed.as_mut().map(|p| &mut p.strokes)
}
