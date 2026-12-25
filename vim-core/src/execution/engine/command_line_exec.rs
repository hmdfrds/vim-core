//! Ex and search command execution for [`VimEngine`].
//!
//! Extracted from `command_line.rs` — contains the methods that run when
//! Enter is pressed in `:` or `/`/`?` command-line mode, plus their
//! helper functions.

use super::ex_line::OnError;
use super::{CommandLineSession, Response, VimEngine};
use crate::commands::actions::effects as action_effects;
use crate::commands::ex::effects as ex_effects;
use crate::commands::helpers::line_of;
use crate::commands::visual::mode::area_start;
use crate::document::Document;
use crate::effects::{Effect, Effects};
use crate::execution::executor_ex;
use crate::execution::{InputContext, Validated};
use crate::grammar::Command;
use crate::keymap::MappingEntry;
use crate::primitives::text_util::snap_to_char_boundary;
use crate::primitives::{Direction, Offset, SelectionRange};
use crate::primitives::{Mode, SearchDirection};
use crate::primitives::{Tags, TrustTag};
use crate::state::VimState;

impl VimEngine {
    /// Execute a multi-cursor command from an ex command output, if present.
    ///
    /// Part of [`Self::apply_ex_output`].
    fn dispatch_mc_from_ex(
        &mut self,
        mc_cmd: Option<&crate::state::MultiCursorCommand>,
        doc_text: &str,
    ) -> Effects {
        let Some(mc_cmd) = mc_cmd else {
            return Effects::new();
        };
        let search_pat = self.state.search().pattern().map(str::to_owned);
        let mc_ctx = crate::execution::multi_cursor_executor::MultiCursorContext {
            text: doc_text,
            search_pattern: search_pat.as_deref(),
            line_count: crate::commands::helpers::line_count(doc_text).max(1),
        };
        match crate::execution::multi_cursor_executor::execute_multi_cursor_command(
            &mut self.state,
            mc_cmd,
            &mc_ctx,
        ) {
            Ok(efx) => {
                let mut mc_efx = Effects::new();
                for effect in efx {
                    mc_efx.push(effect);
                }
                mc_efx
            }
            Err(err) => ex_effects::show_error(err),
        }
    }

    /// Apply what an Ex command asks of the engine besides its own effects:
    /// options, mappings, abbreviations, handlers, the leader, cleared
    /// histories, undo navigation and multi-cursor commands. Returns the
    /// effects that produces, in the order they follow the command's own.
    /// The mappings and abbreviations it defines keep `trust`.
    pub(super) fn apply_ex_output(
        &mut self,
        output: &mut executor_ex::ExExecutionOutput,
        doc_text: &str,
        trust: TrustTag,
    ) -> Effects {
        let mut effects = if output.set_commands.is_empty() {
            Effects::new()
        } else {
            let effects = executor_ex::apply_set_commands(
                &mut self.options,
                &mut self.buffer_overrides,
                &mut self.window_overrides,
                &self.host_owned,
                &output.set_commands,
            );
            self.rebuild_resolved_cache();
            self.rebuild_langmap_if_needed();
            effects
        };
        for change in &output.mapping_changes {
            effects.extend(self.apply_mapping_change(change, trust));
        }
        for change in &output.abbrev_changes {
            effects.extend(self.apply_abbrev_change(change, trust));
        }
        for change in &output.handler_changes {
            self.apply_handler_change(change);
        }
        for change in &output.leader_changes {
            self.apply_leader_change(change);
        }
        if output.clear_message_history {
            self.state.message_history_mut().clear();
        }
        if output.clear_jumplist {
            self.state.jump_list_mut().clear();
        }
        if output.undo_join_pending {
            self.state.undo_tree_mut().join_next();
        }
        if output.last_ex_for_dot.is_some() {
            self.state
                .set_last_ex_for_dot(output.last_ex_for_dot.take());
        }

        let mut undo_effects = match &output.undo_navigation {
            Some(nav) => self.apply_undo_navigation(nav),
            None => Effects::new(),
        };
        // Sync undo effects so that the engine's undo tree state is
        // updated (Undo/Redo effects navigate the tree in the effect
        // processor). Without this, `:later` after `:earlier` would
        // not find any redo target because the tree never moved.
        crate::execution::effect_processor::sync_effects(
            &mut self.state,
            &mut self.parser,
            undo_effects.as_mut_slice(),
        );
        effects.extend(undo_effects);
        effects.extend(self.dispatch_mc_from_ex(output.multi_cursor_command.as_ref(), doc_text));
        effects
    }

    /// Put each cursor but the primary one, which is at `primary`, where
    /// `after` leaves it when its Visual ends.
    pub(super) fn end_visual_of_other_cursors(
        &mut self,
        primary: Offset,
        after: impl Fn(SelectionRange) -> Offset,
    ) {
        let selections = self.state.multi_cursor().selections();
        if selections.len() < 2 {
            return;
        }
        let ended = |area| SelectionRange::insert_cursor(after(area));
        let mut cursors = selections.clone().transform(ended);
        *cursors.primary_mut() = SelectionRange::insert_cursor(primary);
        let cursors = cursors.normalize();
        self.state.multi_cursor_mut().set_selections(cursors);
    }

    /// End the Visual mode `session` came from as `:` does. The effects are
    /// already in the state. Also returns the cursor.
    pub(super) fn end_visual_for_command_line<D: Document>(
        &mut self,
        session: CommandLineSession,
        ctx: &InputContext<'_, D, Validated>,
    ) -> Option<(Effects, Offset)> {
        let visual_type = session.entered_from_mode.visual_type()?;
        let text = ctx.doc().text();
        let tabstop = self.options.tabstop();
        let (mut effects, cursor) = crate::commands::visual::mode::exit_for_command_line(
            text,
            visual_type,
            &visual_area(session, ctx),
            tabstop,
        );
        self.end_visual_of_other_cursors(cursor, |area| {
            area_start(text, visual_type, &area, tabstop)
        });
        crate::execution::effect_processor::sync_effects_with_text(
            &mut self.state,
            &mut self.parser,
            effects.as_mut_slice(),
            Some(text),
        );
        Some((effects, cursor))
    }

    pub(super) fn execute_ex_command_line<D: Document>(
        &mut self,
        input: &str,
        session: CommandLineSession,
        ctx: InputContext<'_, D, Validated>,
        tags: &Tags,
    ) -> Response {
        let register_command = ex_register_command(input, session);
        #[cfg(test)]
        super::mapping_reach::seen::ran(&register_command);
        let execute_command = ex_command_for_execution(
            &register_command,
            session,
            ctx.doc().text(),
            visual_area(session, &ctx),
        );

        let (mut prefix_effects, ctx) = match self.end_visual_for_command_line(session, &ctx) {
            Some((effects, cursor)) => (effects, ctx.with_cursor(cursor)),
            None => (Effects::new(), ctx),
        };
        // Clear any inccommand preview before executing the real command
        if self.options.inccommand_enabled() {
            prefix_effects.extend(Effects::new().clear_substitute_preview());
        }
        crate::execution::effect_processor::sync_effects(
            &mut self.state,
            &mut self.parser,
            prefix_effects.as_mut_slice(),
        );
        let mut effects = prefix_effects;
        effects.extend(self.begin_last_line(&register_command, tags));
        let output = self.run_ex_line(
            execute_command.as_str(),
            ctx,
            OnError::Stop,
            false,
            Some(Mode::Normal),
            tags,
        );
        // The line becomes the last command line after it ran.
        effects.extend(self.end_last_line(&output.effects));
        self.state.set_mode(Mode::Normal);
        effects.extend(output.effects);
        effects.extend(action_effects::switch_mode(Mode::Normal));
        let mut response = Response::with_effects(effects);
        response.host_requests = output.host_requests.into_vec();
        response
    }

    /// Execute an ex command from a `<Cmd>…<CR>` mapping RHS.
    ///
    /// Unlike `execute_ex_command_line`, this does **not** change mode —
    /// the current mode is preserved throughout. There is no command-line
    /// history registration and no visual-exit prefix effects.
    pub(super) fn execute_cmd_mapping<D: Document>(
        &mut self,
        cmd: &str,
        ctx: InputContext<'_, D, Validated>,
        tags: &Tags,
    ) -> Response {
        #[cfg(test)]
        super::mapping_reach::seen::ran(cmd);
        let output = self.run_ex_line(cmd, ctx, OnError::Continue, false, None, tags);
        let mut response = Response::with_effects(output.effects);
        response.host_requests = output.host_requests.into_vec();
        response
    }

    pub(super) fn execute_search_command_line<D: Document>(
        &mut self,
        input: &str,
        session: CommandLineSession,
        ctx: InputContext<'_, D, Validated>,
        direction: Direction,
    ) -> Response {
        // ── Chained search support ──────────────────────────────────
        // Vim supports semicolon-chained searches: `/foo/;?bar` means
        // "search forward for foo, then from that position search backward
        // for bar".  Split on unescaped `;/` and `;?` boundaries.
        let chain = crate::commands::helpers::split_search_chain(input);
        if chain.len() > 1 {
            return self.execute_chained_search(&chain, session, ctx, direction);
        }

        // ── Single-segment search (common path) ─────────────────────
        // Parse search offset from input (e.g. "/pattern/e+3").
        let (pattern_part, offset) = crate::commands::helpers::parse_search_input(input);

        let Some(pattern) = resolve_search_pattern(pattern_part, self.state.search().pattern())
        else {
            return missing_pattern_response(&mut self.state, session);
        };

        self.store_search_pattern(&pattern, direction, offset);
        let mut prefix_effects = ex_effects::set_search_pattern(&pattern, direction);
        let cursor_offset = ctx.cursor_offset_raw();
        // normal_search() resets curswant before it searches.
        let reset = crate::dispatch::reset_curswant(
            ctx.doc().text(),
            crate::primitives::Offset::new(cursor_offset),
            self.options.tabstop(),
        );

        // Restore the mode the user was in before entering the command line, so
        // that execute_search_command (and the dispatch chain it triggers) sees
        // the correct visual mode and derives the right SelectionShape. Without
        // this, the mode is still CommandLine and visual_type() returns None →
        // SelectionShape::Char even when the user entered from Visual(Line).
        self.state.set_mode(session.entered_from_mode);

        let mut command_response =
            self.execute_search_command(session.intent, direction, ctx, session.count);

        if !command_succeeded(&command_response, session.intent.is_some()) {
            // A search that fails does not end Visual.
            let mode = default_mode_after_search(session);
            self.state.set_mode(mode);
            prefix_effects.extend(ex_effects::search_not_found(&pattern, mode));
            prefix_effects.push(reset);
            crate::execution::effect_processor::sync_effects(
                &mut self.state,
                &mut self.parser,
                prefix_effects.as_mut_slice(),
            );
            return Response::with_effects(prefix_effects);
        }

        if session.intent.is_none() {
            prefix_effects.extend(ex_effects::search_jump_marks(cursor_offset));
        }
        crate::execution::effect_processor::sync_effects(
            &mut self.state,
            &mut self.parser,
            prefix_effects.as_mut_slice(),
        );
        self.finish_search_mode(session, &mut command_response);
        prefix_effects.extend(command_response.effects);
        Response::with_effects(prefix_effects)
    }

    /// Execute a chained search (`/foo/;?bar/;/baz`).
    ///
    /// Each segment is executed sequentially.  The cursor position from each
    /// segment becomes the starting position for the next.  If any segment
    /// fails to find a match, the entire chain fails and the cursor stays put.
    ///
    /// Vim semantics (`:help //;`):
    /// - The remembered direction for `n`/`N` is from the **first** segment.
    /// - The remembered pattern for `n`/`N` is from the **last** segment.
    /// - If any segment fails, the cursor doesn't move at all.
    fn execute_chained_search<D: Document>(
        &mut self,
        chain: &[crate::commands::helpers::SearchChainSegment<'_>],
        session: CommandLineSession,
        ctx: InputContext<'_, D, Validated>,
        first_direction: Direction,
    ) -> Response {
        let cursor_offset = ctx.cursor_offset_raw();
        let mut current_cursor = cursor_offset;
        let is_operator = session.intent.is_some();

        // Restore mode before executing (same as single-segment path).
        self.state.set_mode(session.entered_from_mode);

        // The remembered direction for n/N is the first segment's direction.
        let remembered_direction = first_direction;

        // Extract shared context components before the loop so we can rebuild
        // InputContext for each segment without fighting move semantics.
        let doc = ctx.doc();
        let selection = ctx.selection();
        let viewport = ctx.viewport();
        let providers = *ctx.providers();
        let buffer_id = ctx.buffer_id();
        // Consume ctx — we rebuild from parts for each segment.
        drop(ctx);

        let chain_len = chain.len();

        for (seg_idx, segment) in chain.iter().enumerate() {
            let seg_direction = segment.direction_override.unwrap_or(first_direction);

            let (pattern_part, offset) =
                crate::commands::helpers::parse_search_input(segment.input);

            let Some(pattern) = resolve_search_pattern(pattern_part, self.state.search().pattern())
            else {
                return missing_pattern_response(&mut self.state, session);
            };

            // Store pattern with this segment's direction.
            self.store_search_pattern(&pattern, seg_direction, offset);

            let is_last = seg_idx == chain_len - 1;

            // Rebuild context with the current cursor position.
            let mut seg_ctx = InputContext::new(doc, current_cursor)
                .validate_clamped()
                .with_providers(providers);
            if let Some(sel) = selection {
                seg_ctx = seg_ctx.with_selection(sel);
            }
            if let Some(vp) = viewport {
                seg_ctx = seg_ctx.with_viewport(vp);
            }
            if let Some(bid) = buffer_id {
                seg_ctx = seg_ctx.with_buffer_id(bid);
            }

            // For the last segment, preserve operator intent so that the full
            // pipeline (delete, yank, etc.) fires.  Intermediate segments are
            // pure motion: no operator, count=1.
            let seg_response = if is_last {
                self.execute_search_command(session.intent, seg_direction, seg_ctx, session.count)
            } else {
                self.execute_search_command(None, seg_direction, seg_ctx, 1)
            };

            // Check if this segment found a match.
            if !command_succeeded(&seg_response, is_operator && is_last) {
                // Segment failed — abort the entire chain.
                let mode = default_mode_after_search(session);
                self.state.set_mode(mode);
                let mut fail_effects =
                    ex_effects::set_search_pattern(&pattern, remembered_direction);
                fail_effects.extend(ex_effects::search_not_found(&pattern, mode));
                fail_effects.push(crate::dispatch::reset_curswant(
                    doc.text(),
                    crate::primitives::Offset::new(cursor_offset),
                    self.options.tabstop(),
                ));
                crate::execution::effect_processor::sync_effects(
                    &mut self.state,
                    &mut self.parser,
                    fail_effects.as_mut_slice(),
                );
                return Response::with_effects(fail_effects);
            }

            // Extract cursor position from the response for the next segment.
            if let Some(new_cursor) = extract_cursor_from_effects(&seg_response.effects) {
                current_cursor = new_cursor;
            }

            if is_last {
                // Restore the first segment's direction as the remembered
                // direction for n/N.  The last segment's pattern is already
                // stored by store_search_pattern above.
                if let Some(pat) = self.state.search().pattern().map(ToOwned::to_owned) {
                    let off = self.state.search().offset();
                    self.store_search_pattern(&pat, remembered_direction, off);
                }

                // Build the final response with search-pattern effects,
                // jump marks, and the last segment's command effects.
                let last_pattern = self.state.search().pattern().unwrap_or("").to_owned();
                let mut prefix_effects =
                    ex_effects::set_search_pattern(&last_pattern, remembered_direction);

                if session.intent.is_none() {
                    prefix_effects.extend(ex_effects::search_jump_marks(cursor_offset));
                }
                crate::execution::effect_processor::sync_effects(
                    &mut self.state,
                    &mut self.parser,
                    prefix_effects.as_mut_slice(),
                );

                let mut response = Response::with_effects(prefix_effects);
                // Append the last segment's effects (SetCursor, mode, etc.)
                response.effects.extend(seg_response.effects);
                self.finish_search_mode(session, &mut response);
                return response;
            }

            // Intermediate segments: discard effects (we only need the cursor
            // position, already extracted above).
        }

        // Should never reach here (the loop always returns on the last segment).
        debug_assert!(false, "chained search loop fell through");
        Response::ignored()
    }

    fn store_search_pattern(
        &mut self,
        pattern: &str,
        direction: Direction,
        offset: crate::state::SearchOffset,
    ) {
        let search_direction = if direction.is_forward() {
            SearchDirection::Forward
        } else {
            SearchDirection::Backward
        };
        self.state.search_mut().set_pattern_with_offset(
            pattern.to_owned(),
            search_direction,
            offset,
        );
    }

    fn finish_search_mode(&mut self, session: CommandLineSession, response: &mut Response) {
        // Ctrl-O one-shot: return to original insert/replace mode instead of
        // Normal. Handles `i<C-o>/pattern<CR>` returning to Insert.
        let return_to = self.state.take_return_to();
        if let Some(return_mode) = return_to.target_mode() {
            self.state.set_mode(return_mode);
            response
                .effects
                .extend(action_effects::switch_mode(return_mode).into_vec());
            // The text is as the search found it: a search changes none.
            let cursor = self.state.undo_cursor_hint().get();
            self.begin_restarted_insert(response, None, cursor);
            return;
        }

        let target_mode = default_mode_after_search(session);
        if !command_sets_mode(response) {
            self.state.set_mode(target_mode);
            response
                .effects
                .extend(action_effects::switch_mode(target_mode).into_vec());
        }
    }

    fn execute_search_command<D: Document>(
        &mut self,
        intent: Option<crate::grammar::OperatorSearchIntent>,
        _direction: Direction,
        ctx: InputContext<'_, D, Validated>,
        search_count: u32,
    ) -> Response {
        use crate::grammar::types::Motion;
        use std::num::NonZeroU32;
        // Always use SearchNext: the direction is already stored in engine
        // state by store_search_pattern(), so SearchNext follows it directly.
        // Using SearchPrev here would *reverse* the stored direction, making
        // ?pattern search forward instead of backward.
        let motion = Motion::SearchNext;
        let search_count = NonZeroU32::new(search_count).unwrap_or(NonZeroU32::MIN);

        let command = if let Some(operator) = intent {
            Command::OperatorMotion {
                count: operator.count,
                register: operator.register,
                operator: operator.operator,
                motion,
                force_type: None,
            }
        } else {
            Command::Motion {
                count: search_count,
                motion,
                explicit_count: false,
            }
        };
        match self.execute_effect_plan(command, self.is_repeating, ctx) {
            Ok(response) => response,
            Err(ref err) => self.handle_pipeline_error(err),
        }
    }

    /// Apply a single mapping change from `:map`/`:noremap`/`:unmap`.
    ///
    /// Parses the raw notation strings with access to `self.keymap` so that
    /// `<Action>(name)` and `<Plug>(name)` can be resolved against the
    /// keymap's name registries. Returns the error the change gives.
    pub(super) fn apply_mapping_change(
        &mut self,
        change: &executor_ex::MappingChange,
        trust: TrustTag,
    ) -> Effects {
        match change {
            executor_ex::MappingChange::Define {
                modes,
                lhs_raw,
                rhs_raw,
                kind,
                flags,
                buffer,
            } => {
                let lhs_seq = crate::execution::key_notation::parse_mapping_keys(
                    lhs_raw,
                    Some(&mut self.keymap),
                );
                if flags.unique {
                    if let Some(error) = self.unique_mapping_error(modes, &lhs_seq, *buffer) {
                        return ex_effects::show_error(error);
                    }
                }
                let flags = crate::keymap::MappingFlags {
                    unique: false,
                    ..*flags
                };
                let (rhs_seq, expr_text) = if flags.expr {
                    (Vec::new(), Some(rhs_raw.clone()))
                } else {
                    let rhs = executor_ex::parse_key_notation_sequence_with_keymap(
                        rhs_raw,
                        Some(&mut self.keymap),
                    );
                    (rhs, None)
                };
                let entry =
                    MappingEntry::with_flags(rhs_seq, *kind, flags, expr_text).with_trust(trust);
                for &mode in modes {
                    self.keymap.take_visual_modes(mode, &lhs_seq, *buffer);
                    self.typeahead.buffer.clear();
                    if *buffer {
                        self.keymap.map_buffer_entry(mode, &lhs_seq, entry.clone());
                    } else {
                        self.keymap.map_entry(mode, &lhs_seq, entry.clone());
                    }
                    self.key_interest_dirty = true;
                }
            }
            executor_ex::MappingChange::Remove {
                modes,
                lhs_raw,
                buffer,
            } => {
                let lhs_seq = crate::execution::key_notation::parse_mapping_keys(
                    lhs_raw,
                    Some(&mut self.keymap),
                );
                let mut removed = false;
                for &mode in modes {
                    removed |= self.unmap_in(mode, &lhs_seq, *buffer);
                    removed |= self.keymap.take_visual_modes(mode, &lhs_seq, *buffer);
                }
                // do_map(): when no keys match, a second round removes the
                // mappings whose right-hand side is the argument.
                if !removed {
                    for &mode in modes {
                        for lhs in self.keymap.keys_mapped_to(mode, &lhs_seq, *buffer) {
                            removed |= self.unmap_in(mode, &lhs, *buffer);
                        }
                        for &other in mode.overlapping() {
                            for lhs in self.keymap.keys_mapped_to(other, &lhs_seq, *buffer) {
                                removed |= if mode == crate::keymap::MappingMode::Visual {
                                    self.unmap_in(other, &lhs, *buffer)
                                } else {
                                    self.keymap.take_visual_modes(mode, &lhs, *buffer)
                                };
                            }
                        }
                    }
                }
                if !removed {
                    return ex_effects::show_error(crate::errors::VimError::NoSuchMapping);
                }
            }
            executor_ex::MappingChange::ClearAll { modes, buffer } => {
                for &mode in modes {
                    self.keymap.clear_visual_modes(mode, *buffer);
                    if *buffer {
                        self.clear_buffer_mappings_for(mode);
                    } else {
                        self.clear_mappings_for(mode);
                    }
                }
            }
        }
        Effects::new()
    }

    /// Remove the mapping of `lhs` in `mode`, from the current buffer's
    /// mappings when `buffer`. Whether there was one.
    fn unmap_in(
        &mut self,
        mode: crate::keymap::MappingMode,
        lhs: &[crate::keymap::KeyEvent],
        buffer: bool,
    ) -> bool {
        if buffer {
            self.unmap_buffer(mode, lhs).is_some()
        } else {
            self.unmap(mode, lhs).is_some()
        }
    }

    /// The error `<unique>` gives for `lhs` in `modes`, as `do_map()`
    /// finds it: E225 for a buffer mapping whose keys are mapped in every
    /// buffer, E227 for keys mapped in the same place.
    fn unique_mapping_error(
        &self,
        modes: &[crate::keymap::MappingMode],
        lhs: &[crate::keymap::KeyEvent],
        buffer: bool,
    ) -> Option<crate::errors::VimError> {
        let mapped = |buffer| {
            modes.iter().any(|&mode| {
                std::iter::once(&mode)
                    .chain(mode.overlapping())
                    .any(|&mm| self.keymap.exact_mapping(mm, lhs, buffer).is_some())
            })
        };
        let keys = || {
            let keys = self.keymap.resolved_keys(lhs);
            keys.iter()
                .map(crate::keymap::KeyEvent::to_vim_notation)
                .collect::<String>()
                .into()
        };
        if buffer && mapped(false) {
            return Some(crate::errors::VimError::GlobalMappingExists(keys()));
        }
        mapped(buffer).then(|| crate::errors::VimError::MappingExists(keys()))
    }

    /// Apply a single abbreviation change from `:abbreviate`/`:unabbreviate`/`:abclear`.
    ///
    /// Returns effects (e.g. info messages for listing) that should be merged
    /// into the response.
    pub(super) fn apply_abbrev_change(
        &mut self,
        change: &executor_ex::AbbrevChange,
        trust: TrustTag,
    ) -> Effects {
        use crate::commands::ex::abbreviation;

        match change {
            executor_ex::AbbrevChange::Define {
                trigger,
                replacement,
                mode,
                noremap,
                unique,
            } => {
                if let (true, Some(trigger), Some(_)) = (*unique, trigger, replacement) {
                    if self.abbrev_table.defines(trigger, *mode) {
                        let error =
                            crate::errors::VimError::AbbreviationExists(trigger.as_str().into());
                        return ex_effects::show_error(error);
                    }
                }
                let is_keyword = |c: char| crate::primitives::is_word_char(c);
                let defined = abbreviation::Defined {
                    mode: *mode,
                    noremap: *noremap,
                    trust,
                };
                abbreviation::abbreviate_tagged(
                    trigger.as_deref(),
                    replacement.as_deref(),
                    defined,
                    &mut self.abbrev_table,
                    &is_keyword,
                )
                .unwrap_or_default()
            }
            executor_ex::AbbrevChange::Remove { trigger, mode } => {
                abbreviation::unabbreviate(trigger, *mode, &mut self.abbrev_table)
                    .unwrap_or_else(ex_effects::show_error)
            }
            executor_ex::AbbrevChange::Clear { mode } => {
                abbreviation::ab_clear(*mode, &mut self.abbrev_table)
            }
        }
    }

    /// Apply a single handler change from `:sethandler`.
    pub(super) fn apply_handler_change(&mut self, change: &executor_ex::HandlerChange) {
        if let Some(key) = change.key {
            for &mode in &change.modes {
                self.handler_map.set(key, mode, change.handler);
            }
            self.key_interest_dirty = true;
        }
    }
}

fn resolve_search_pattern(input: &str, previous: Option<&str>) -> Option<String> {
    if !input.is_empty() {
        return Some(input.to_owned());
    }
    previous.map(ToOwned::to_owned)
}

fn command_sets_mode(response: &Response) -> bool {
    response
        .effects
        .iter()
        .any(|effect| matches!(effect, Effect::SetMode { .. } | Effect::BeginInsert { .. }))
}

fn command_succeeded(response: &Response, operator_search: bool) -> bool {
    if operator_search {
        return !response.effects.is_empty();
    }
    response
        .effects
        .iter()
        .any(|effect| matches!(effect, Effect::SetCursor { .. }))
}

/// Extract the final cursor position from a response's effects.
///
/// Scans effects for the last `SetCursor` or `SetSelection` and returns
/// the cursor byte offset.  Used by chained searches to determine the
/// starting position for the next segment.
fn extract_cursor_from_effects(effects: &[Effect]) -> Option<usize> {
    let mut cursor = None;
    for effect in effects {
        match effect {
            Effect::SetCursor { offset } => {
                cursor = Some(offset.get());
            }
            Effect::SetSelection { head, .. } => {
                cursor = Some(head.get());
            }
            _ => {}
        }
    }
    cursor
}

const fn default_mode_after_search(session: CommandLineSession) -> Mode {
    if session.intent.is_none() && session.entered_from_mode.is_visual() {
        session.entered_from_mode
    } else {
        Mode::Normal
    }
}

fn missing_pattern_response(state: &mut VimState, session: CommandLineSession) -> Response {
    let mode = default_mode_after_search(session);
    state.set_mode(mode);
    Response::with_effects(ex_effects::missing_pattern(mode))
}

fn ex_register_command(input: &str, session: CommandLineSession) -> String {
    if session.entered_from_mode.is_visual() {
        let command = input.trim_start();
        if command.starts_with("'<,'>") {
            command.to_owned()
        } else {
            format!("'<,'>{command}")
        }
    } else {
        // Store the raw input (including leading whitespace) in the `:` register.
        // Vim preserves leading whitespace in the command history/register.
        input.to_owned()
    }
}

fn ex_command_for_execution(
    command: &str,
    session: CommandLineSession,
    text: &str,
    area: SelectionRange,
) -> String {
    if !session.entered_from_mode.is_visual() || !command.starts_with("'<,'>") {
        return command.to_owned();
    }
    let (start, end) = selection_line_range(text, area);
    let rest = &command["'<,'>".len()..];
    format!("{start},{end}{rest}")
}

fn selection_line_range(text: &str, area: SelectionRange) -> (usize, usize) {
    let start = line_of(text, area.start().get()) + 1;
    let end = line_of(text, area.end().get()) + 1;
    (start, end)
}

/// The Visual area `session` was opened on: as the host has it now, else as
/// it was then, else the cursor.
fn visual_area<D: Document>(
    session: CommandLineSession,
    ctx: &InputContext<'_, D, Validated>,
) -> SelectionRange {
    let area = ctx.selection().or(session.selection);
    let area = area.unwrap_or_else(|| SelectionRange::insert_cursor(ctx.cursor_offset()));
    let inside = |at: Offset| Offset::new(snap_to_char_boundary(ctx.doc().text(), at.get()));
    SelectionRange::new(inside(area.anchor()), inside(area.head()))
}
