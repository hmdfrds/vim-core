//! Mapping API methods for `VimEngine`.
//!
//! This module contains the shell-facing API for user key mappings:
//! mapping CRUD, leader key management, timeoutlen configuration,
//! buffer-local mapping lifecycle, and mapping expansion draining.
//!
//! Extracted from `engine.rs` for single-responsibility decomposition.

use super::{Response, VimEngine};
use crate::execution::executor_ex::LeaderChange;
use crate::execution::script_expr::Value;
use crate::keymap::{
    BufferMappings, KeyEvent, MappingEntry, MappingFlags, MappingKind, MappingMode, MappingOwner,
    TrieLookup,
};
use crate::primitives::{AbbrevMode, VarScope};

/// The `g:` variable that holds the leader (`local`: the local leader).
const fn leader_variable(local: bool) -> &'static str {
    if local {
        "maplocalleader"
    } else {
        "mapleader"
    }
}

impl VimEngine {
    // ═══════════════════════════════════════════════════════════════════════
    // Mapping expansion
    // ═══════════════════════════════════════════════════════════════════════

    /// Whether the mapping expander has buffered keys waiting for more input.
    ///
    /// When this returns `true` after `process()`, the shell should start a
    /// timer of [`Self::timeoutlen()`] ms. If no further key arrives before the
    /// timer fires, the shell calls [`Self::resolve_timeout()`].
    ///
    /// Note: this checks the **pending mapping prefix** sub-buffer (multi-key
    /// LHS awaiting timeout resolution), NOT the main typeahead buffer. For
    /// checking whether there are keys to drain, use [`Self::has_pending_keys()`].
    #[inline]
    #[must_use]
    pub const fn has_pending_mapping(&self) -> bool {
        self.typeahead.buffer.has_pending()
    }

    /// Format the pending mapping keys as a Vim notation string for display.
    ///
    /// Returns an empty string if no mapping keys are pending.
    #[must_use]
    pub fn pending_mapping_display(&self) -> crate::VimString {
        self.typeahead.buffer.pending_display()
    }

    /// Returns the effective timeout in milliseconds for the current pending
    /// mapping prefix, or `None` if there is no pending input.
    ///
    /// When the sequence starts with Escape (typical for terminal escape codes
    /// such as arrow keys), `ttimeoutlen` is used instead of `timeoutlen` so
    /// that pressing bare `<Esc>` is recognised quickly:
    ///
    /// - `ttimeoutlen == -1` (default): fall back to `timeoutlen`.
    /// - `ttimeoutlen >= 0`: use that value directly (clamped to 0 if negative
    ///   due to the `i32` storage; -1 is the only sentinel).
    ///
    /// For non-Escape prefixes the full `timeoutlen` is always used.
    #[must_use]
    pub fn pending_timeout_ms(&self) -> Option<u64> {
        if !self.has_pending_mapping() {
            return None;
        }
        let starts_with_esc = self.typeahead.buffer.pending_starts_with_escape();
        let timeout = if starts_with_esc {
            match self.options.ttimeoutlen_ms() {
                -1 => u64::from(self.options.timeoutlen_ms()),
                n => u64::try_from(n).unwrap_or(0),
            }
        } else {
            u64::from(self.options.timeoutlen_ms())
        };
        Some(timeout)
    }

    /// Whether the given key could start a mapping in the current mode.
    ///
    /// Returns `true` if the keymap has any mapping (exact or prefix) whose
    /// LHS begins with `key` in the mode the key is looked up in: after an
    /// operator the Operator-pending mappings, and none for a key a command
    /// reads as its argument (after `f`, `g`, `"` and the like). Used by the shell's
    /// passthrough system: mappings take priority over passthrough, so if
    /// a key could trigger a mapping, it must not be passed through to Godot.
    #[must_use]
    pub fn could_start_mapping(&self, key: KeyEvent) -> bool {
        self.next_key_mapping_mode(key)
            .is_some_and(|mm| !matches!(self.keymap.lookup(mm, &[key]), TrieLookup::NoMatch))
    }

    /// Force-resolve any pending mapping prefix (called when timeoutlen expires).
    ///
    /// If the current prefix has an exact match, expands it. Otherwise the
    /// first buffered key runs unmapped and the rest are looked up again, as
    /// Vim's getchar.c `handle_mapping()` does after a timeout.
    ///
    /// The resolved first key is injected into the typeahead buffer (not returned
    /// to the caller) so the shell can drain all resolved keys uniformly via
    /// [`Self::drain_next_key()`]. The first key is NOREMAP, so the prefix
    /// that timed out does not capture it again.
    ///
    /// An `<expr>` mapping comes back as the response's
    /// [`HostRequest::EvaluateMapping`](crate::execution::HostRequest::EvaluateMapping),
    /// to answer like one of [`process`](Self::process). A mapping that
    /// recurses too deep gives its error as an effect. Any other response is
    /// empty.
    pub fn resolve_timeout(&mut self) -> Response {
        use crate::execution::engine::typeahead::{ResolveResult, TypeaheadEntry};
        self.settle_host_prefix_for_timeout();
        let mode = self
            .typeahead
            .buffer
            .pending_keys()
            .first()
            .and_then(|&k| self.next_key_lookup(k))
            .unwrap_or_else(|| self.state.mode());
        debug!(target: "vim::engine::mapping", "mapping lookup resolved (mode={mode:?})");
        match self.typeahead.buffer.force_resolve(&self.keymap, mode) {
            Some(ResolveResult::Dispatch(key, flags) | ResolveResult::Mapped(key, flags)) => {
                // Inject back into the buffer so drain_next_key() picks it up.
                // The flags (typically NOREMAP for flushed literals, or
                // noremap_rhs for expanded mappings) are preserved, and
                // process() honors them via drained_flags to prevent
                // re-entering the pending state.
                let tags = self.typeahead.buffer.resolved_tags().clone();
                self.typeahead
                    .buffer
                    .inject_front([TypeaheadEntry::tagged(key, flags, tags)]);
            }
            Some(ResolveResult::ExprMapping {
                expression,
                kind,
                mode: mapping_mode,
                silent,
            }) => {
                let tags = self.typeahead.buffer.resolved_tags().clone();
                return self.handle_expr_mapping(expression, mapping_mode, kind, silent, tags);
            }
            Some(ResolveResult::RecursionOverflow) => {
                return self.recursion_overflow();
            }
            Some(ResolveResult::Pending | ResolveResult::Consumed) | None => {}
        }
        Response::consumed_empty()
    }

    /// Drop every waiting key of a mapping that recurses too deep, and say so.
    pub(super) fn recursion_overflow(&mut self) -> Response {
        self.typeahead.buffer.clear();
        self.state.clear_transient();
        Response::with_effects(crate::effects::Effects::new().show_error(
            crate::errors::VimError::RecursiveMacro {
                register: ' ',
                depth: 100,
            },
        ))
    }

    // ═══════════════════════════════════════════════════════════════════════
    // Configuration
    // ═══════════════════════════════════════════════════════════════════════

    /// Get the current mapping timeout in milliseconds.
    #[inline]
    #[must_use]
    pub const fn timeoutlen(&self) -> u32 {
        self.options.timeoutlen_ms()
    }

    /// Set the mapping timeout in milliseconds.
    #[inline]
    pub const fn set_timeoutlen(&mut self, ms: u32) {
        self.options.set_timeoutlen_ms(ms);
    }

    /// Get the current leader key: the first one when the leader has
    /// several (see [`leader_keys`](Self::leader_keys)).
    #[inline]
    #[must_use]
    pub const fn leader(&self) -> KeyEvent {
        self.keymap.leader()
    }

    /// Get every key of the current leader, which `:let mapleader` can
    /// make several.
    #[inline]
    #[must_use]
    pub fn leader_keys(&self) -> &[KeyEvent] {
        self.keymap.leader_keys()
    }

    /// Get every key of the current local leader (`:let maplocalleader`).
    #[inline]
    #[must_use]
    pub fn local_leader_keys(&self) -> &[KeyEvent] {
        self.keymap.local_leader_keys()
    }

    /// Apply `:let mapleader` or `:let maplocalleader`: the value goes to
    /// the `g:` variable, as in Vim, and the leader comes from it.
    pub(super) fn apply_leader_change(&mut self, change: &LeaderChange) {
        let name = leader_variable(change.local);
        self.state
            .variable_store_mut()
            .set(VarScope::Global, name, change.value.clone());
        self.sync_leader(change.local);
    }

    /// Take the leader (`local`: the local leader) from `g:mapleader`
    /// (`g:maplocalleader`) as it is now.
    pub(super) fn sync_leader(&mut self, local: bool) {
        let text = self
            .state
            .variable_store()
            .get(VarScope::Global, leader_variable(local))
            .and_then(Value::from_variable)
            .map(|value| value.text().into_owned())
            .unwrap_or_default();
        self.keymap.set_leader_text(local, &text);
    }

    /// Set the leader key.
    ///
    /// Only affects mappings defined **after** this call.
    #[inline]
    pub const fn set_leader(&mut self, key: KeyEvent) {
        self.keymap.set_leader(key);
    }

    // ═══════════════════════════════════════════════════════════════════════
    // User mapping CRUD
    // ═══════════════════════════════════════════════════════════════════════

    /// Add a user mapping in the global mapping layer.
    #[inline]
    pub fn map(
        &mut self,
        mm: MappingMode,
        from: &[KeyEvent],
        to: Vec<KeyEvent>,
        kind: MappingKind,
        flags: MappingFlags,
    ) {
        self.keymap.map(mm, from, to, kind, flags);
        self.key_interest_dirty = true;
    }

    /// Add a user mapping with full flag support (including `<expr>` text).
    ///
    /// When `flags.expr` is `true`, `expr_text` holds the expression string
    /// to evaluate at expansion time. The `to` parameter is ignored for expr
    /// mappings.
    #[inline]
    pub fn map_with_expr(
        &mut self,
        mm: MappingMode,
        from: &[KeyEvent],
        to: Vec<KeyEvent>,
        kind: MappingKind,
        flags: MappingFlags,
        expr_text: Option<crate::VimString>,
    ) {
        self.keymap
            .map_with_expr(mm, from, to, kind, flags, expr_text);
        self.key_interest_dirty = true;
    }

    /// Remove a user mapping from the global mapping layer.
    #[inline]
    pub fn unmap(&mut self, mm: MappingMode, from: &[KeyEvent]) -> Option<MappingEntry> {
        self.key_interest_dirty = true;
        self.keymap.unmap(mm, from)
    }

    /// Clear all user mappings across all modes.
    #[inline]
    pub fn clear_mappings(&mut self) {
        self.keymap.clear_all_mappings();
        self.key_interest_dirty = true;
    }

    /// Clear what a config can define, so the host can source it again
    /// from a clean slate: the user's mappings in every mode, every
    /// abbreviation, the [`handler_map`](Self::handler_map), and the leader
    /// and local leader, which go back to `\` with `g:mapleader` and
    /// `g:maplocalleader` removed.
    ///
    /// Mappings a host registered with
    /// [`register_host_mappings`](Self::register_host_mappings), the
    /// engine's own and buffer-local ones stay, as do options, other
    /// variables, registers and marks. Vim has no such call: sourcing a
    /// file again adds to what it defined.
    pub fn reset_config_state(&mut self) {
        self.keymap
            .remove_global_mappings_by_owner(&MappingOwner::User);
        self.abbrev_table.clear(AbbrevMode::Both);
        self.handler_map.clear();
        for local in [false, true] {
            self.state
                .variable_store_mut()
                .delete(VarScope::Global, leader_variable(local));
            self.sync_leader(local);
        }
        self.key_interest_dirty = true;
    }

    /// Clear user mappings for a specific mode.
    #[inline]
    pub fn clear_mappings_for(&mut self, mm: MappingMode) {
        self.keymap.clear(mm);
        self.key_interest_dirty = true;
    }

    // ═══════════════════════════════════════════════════════════════════════
    // Buffer-local mapping CRUD
    // ═══════════════════════════════════════════════════════════════════════

    /// Add a buffer-local mapping.
    #[inline]
    pub fn map_buffer(
        &mut self,
        mm: MappingMode,
        from: &[KeyEvent],
        to: Vec<KeyEvent>,
        kind: MappingKind,
        flags: MappingFlags,
    ) {
        self.keymap.map_buffer(mm, from, to, kind, flags);
        self.key_interest_dirty = true;
    }

    /// Remove a buffer-local mapping.
    #[inline]
    pub fn unmap_buffer(&mut self, mm: MappingMode, from: &[KeyEvent]) -> Option<MappingEntry> {
        self.key_interest_dirty = true;
        self.keymap.unmap_buffer(mm, from)
    }

    /// Clear all buffer-local mappings across all modes.
    #[inline]
    pub fn clear_buffer_mappings(&mut self) {
        self.keymap.clear_all_buffer_mappings();
        self.key_interest_dirty = true;
    }

    /// Clear buffer-local mappings for a specific mode.
    #[inline]
    pub fn clear_buffer_mappings_for(&mut self, mm: MappingMode) {
        self.keymap.clear_buffer(mm);
        self.key_interest_dirty = true;
    }

    /// Extract buffer-local mappings for the current buffer.
    ///
    /// Call before switching away from a buffer.
    /// A half-typed mapping prefix goes with the buffer. The keys that wait
    /// behind it stay, as Vim's typeahead does.
    #[inline]
    pub fn take_buffer_mappings(&mut self) -> BufferMappings {
        self.typeahead.buffer.drop_pending();
        self.key_interest_dirty = true;
        self.keymap.take_buffer_mappings()
    }

    /// Install buffer-local mappings for a buffer.
    ///
    /// Call after switching to a buffer.
    /// Drops a half-typed mapping prefix, as
    /// [`take_buffer_mappings`](Self::take_buffer_mappings) does.
    #[inline]
    pub fn set_buffer_mappings(&mut self, bm: BufferMappings) {
        self.typeahead.buffer.drop_pending();
        self.keymap.set_buffer_mappings(bm);
        self.key_interest_dirty = true;
    }
}
