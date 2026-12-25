//! Running an Ex command line for [`VimEngine`]: each `|` command runs on
//! the text, cursor and marks the command before it left, as Vim's
//! `do_cmdline()` runs them, and `:g` runs its commands one marked line at
//! a time (ex_cmds.c `ex_global()`, `global_exe()`).
//!
//! The host applies the effects in order, so each command's effects are
//! computed on an [`OwnedDocument`] that has the effects before them
//! applied, and the engine's state is synced after each command.

use crate::VimString;
use smallvec::SmallVec;

use super::cmdline_judge::PieceVerdict;
use super::shadow_document::OwnedDocument;
use super::VimEngine;
use crate::commands::ex::global::LineMarks;
use crate::document::Document;
use crate::effects::{Effect, Effects, InfoMessage, LineModCounts};
use crate::errors::VimError;
use crate::execution::executor_ex::{self, ExExecutionOutput, GlobalCommand};
use crate::execution::{ExecutionContext, HostRequest, InputContext, Validated};
use crate::grammar::ex_parser::{nest, parse_ex_piece_at};
use crate::grammar::split_ex_pipeline;
use crate::grammar::types::{ExCommand, ExRange, ModifierFlags};
use crate::primitives::{
    Direction, Mode, Position, RegisterName, SelectionRange, Tags, UndoCursorStrategy,
};

/// Vim's default 'report': a `:g` reports more changed lines than this.
const REPORT: usize = 2;

/// Whether an error ends a command line (ex_docmd.c `do_cmdline()`): it
/// does for a typed line, `@:` and a line of `:@r`, not for a `<Cmd>`
/// mapping or the commands `:g` runs on a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OnError {
    /// The commands after the error do not run.
    Stop,
    /// They run.
    Continue,
}

/// What a command line gave.
pub(super) struct ExLineOutput {
    /// Its effects, synced to the engine's state.
    pub effects: Effects,
    /// The host requests of its commands.
    pub host_requests: SmallVec<[HostRequest; 4]>,
}

/// How a line's undo groups are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UndoGroups {
    /// Each command keeps its own.
    Own,
    /// They are folded into one, so the line is one undo step.
    Merged,
    /// Folded, and the one group is open.
    Open,
}

/// The text, cursor and output of a command line as it runs.
struct Run<'d, D: Document> {
    /// The line's input, with the host's text.
    input: InputContext<'d, D, Validated>,
    /// The text once a command changed it.
    shadow: Option<OwnedDocument>,
    cursor: usize,
    /// Dropped once the text changes.
    selection: Option<SelectionRange>,
    resolved_options: bool,
    /// Set after each command's sync, before the engine applies its output.
    mode_after: Option<Mode>,
    effects: Effects,
    host_requests: SmallVec<[HostRequest; 4]>,
    undo: UndoGroups,
    /// A command changed the text.
    dot: bool,
    /// The text is no longer known, as after `:undo`.
    lost: bool,
    /// The modifiers of the commands this line runs for, such as the
    /// `:silent` before a `:g`.
    modifiers: ModifierFlags,
    /// Inside how many `:g`.
    global_depth: u8,
    /// The lines the outer `:g` has yet to run on.
    marks: Option<LineMarks>,
    /// Substitutions and the lines they changed inside `:g`.
    substitutions: (usize, usize),
    /// The tags of the keys that made the line.
    tags: Tags,
}

impl<'d, D: Document> Run<'d, D> {
    const fn host(&self) -> &'d D {
        self.input.doc()
    }

    fn text(&self) -> &str {
        self.shadow
            .as_ref()
            .map_or_else(|| self.host().text(), OwnedDocument::text)
    }

    fn line_start(&self, line: usize) -> Option<usize> {
        match &self.shadow {
            Some(doc) => doc.line_index().line_start(line),
            None => self
                .host()
                .pos_to_offset(Position::from_raw(line, 0))
                .map(crate::primitives::Offset::get),
        }
    }

    fn cursor_line(&self) -> usize {
        let text = self.text();
        let cursor = self.cursor.min(text.len());
        crate::commands::helpers::line_count(text.get(..cursor).unwrap_or_default())
            .saturating_sub(1)
    }

    /// Follow `effects` as the host applies them: the text, the `:g` marks
    /// and the cursor.
    fn follow(&mut self, effects: &[Effect]) {
        for effect in effects {
            let (start, end, new) = match effect {
                Effect::Insert { offset, text } => (offset.get(), offset.get(), text.as_str()),
                Effect::Delete { range } => (range.start().get(), range.end().get(), ""),
                Effect::Replace { range, text } => {
                    (range.start().get(), range.end().get(), text.as_str())
                }
                Effect::SetCursor { offset } => {
                    self.cursor = offset.get();
                    continue;
                }
                Effect::Undo { .. } | Effect::Redo { .. } | Effect::UndoLine { .. } => {
                    self.lost = true;
                    continue;
                }
                _ => continue,
            };
            let host = self.host();
            let doc = self
                .shadow
                .get_or_insert_with(|| OwnedDocument::new(host.text()));
            if let Some(marks) = &mut self.marks {
                marks.edit(doc.text(), start, end, new);
            }
            match effect {
                Effect::Insert { .. } => doc.apply_insert(start, new),
                Effect::Delete { .. } => doc.apply_delete(start, end),
                _ => doc.apply_replace(start, end, new),
            }
            self.selection = None;
        }
    }

    /// Take the undo groups out of `effects` and open the line's one group
    /// where the first was, or before the first change. Whether `effects`
    /// change the text in a group a command before opened.
    fn merge_undo_groups(&mut self, effects: &mut Effects) -> bool {
        if self.undo == UndoGroups::Own {
            return false;
        }
        let was_open = self.undo == UndoGroups::Open;
        let mut changes = false;
        let mut kept = Effects::new();
        for effect in effects.drain() {
            match effect {
                Effect::BeginUndoGroup { cursor_strategy } => {
                    self.open_group(&mut kept, cursor_strategy);
                }
                Effect::EndUndoGroup { .. } => {}
                effect => {
                    if matches!(
                        effect,
                        Effect::Insert { .. } | Effect::Delete { .. } | Effect::Replace { .. }
                    ) {
                        changes = true;
                        self.open_group(&mut kept, UndoCursorStrategy::FirstEdit);
                    }
                    kept.push(effect);
                }
            }
        }
        *effects = kept;
        was_open && changes
    }

    fn open_group(&mut self, effects: &mut Effects, cursor_strategy: UndoCursorStrategy) {
        if self.undo != UndoGroups::Open {
            self.undo = UndoGroups::Open;
            effects.push(Effect::BeginUndoGroup { cursor_strategy });
        }
    }
}

/// The counts of a `:s` report, "3 substitutions on 2 lines".
fn substitution_report(effects: &Effects) -> Option<(usize, usize)> {
    effects.iter().find_map(|effect| {
        let Effect::ShowInfo {
            info: InfoMessage::Text(text),
        } = effect
        else {
            return None;
        };
        let (count, rest) = text.split_once(' ')?;
        let count = count.parse().ok()?;
        let rest = rest
            .strip_prefix("substitutions")
            .or_else(|| rest.strip_prefix("substitution"))?;
        let lines = rest
            .strip_prefix(" on ")
            .and_then(|rest| rest.split_once(' '))
            .and_then(|(lines, _)| lines.parse().ok())
            .unwrap_or(1);
        Some((count, lines))
    })
}

/// Whether `piece`, run `depth` levels deep, is `:undo`, `:redo`,
/// `:earlier` or `:later`.
fn moves_in_undo(piece: &str, depth: u8) -> bool {
    matches!(
        parse_ex_piece_at(piece, depth).1,
        Ok(ExCommand::Earlier { .. }
            | ExCommand::Later { .. }
            | ExCommand::Redo
            | ExCommand::UndoSequence { .. })
    )
}

/// What a `:normal` goes back to.
pub(crate) struct HeldReturn {
    /// The return of a `<C-o>`.
    pub(super) to: crate::primitives::ReturnTo,
    /// The line whose end that `<C-o>` left from.
    pub(super) eol_line: Option<usize>,
    /// The Insert or Replace it runs in.
    pub(super) insert: Option<Mode>,
}

/// How often the keys of a `:normal` inside another may run for one line of
/// the outermost, besides [`INNER_RUNS_PER_LINE`].
const INNER_RUNS: usize = 1_000;

/// So many times over the text, a `:normal` for each line is no loop.
const INNER_RUNS_PER_LINE: usize = 4;

/// What bounds `:normal` commands that run each other: each level is
/// bounded, and 30 levels of two each are not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::execution) struct InnerNormals {
    /// The runs left, once there was one.
    left: Option<usize>,
    /// Every `:normal` ends, as at Vim's `got_int`.
    stopped: bool,
}

/// The keys that wait behind a `:normal` while it runs.
pub(crate) struct SavedTypeahead {
    entries: Vec<super::typeahead::TypeaheadEntry>,
    macro_stack: Vec<super::macro_replay::MacroFrame>,
    macro_effect_counter: usize,
    replay_depth: u32,
    held_keys: std::collections::VecDeque<crate::keymap::KeyEvent>,
    mapping_depth: u8,
}

/// A command line run at the top level, kept until it and the `:normal`
/// commands it left for the host have run: then it becomes the last
/// command line, unless it ran the last one with `@:` or `:@:`
/// (ex_docmd.c `do_cmdline()` "to make :@: work"; register.c
/// `do_execreg()`).
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct PendingLine {
    /// `None` once it ran the last command line.
    line: Option<VimString>,
    /// The tags of the line.
    tags: Tags,
    /// Its `:normal` commands the host has yet to complete.
    norms: usize,
}

impl VimEngine {
    /// Run `run` one nesting level deeper, or give E169 past
    /// [`crate::grammar::ex_parser::MAX_NESTING`] without running it.
    pub(super) fn nested<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> Result<T, VimError> {
        let outer = self.nesting;
        self.nesting = nest(outer)?;
        let output = run(self);
        self.nesting = outer;
        Ok(output)
    }

    /// Enter a `:normal` one nesting level deeper, or give E169. Each
    /// call that succeeds is paired with [`Self::leave_normal`].
    pub(crate) fn enter_normal(&mut self) -> Result<(), VimError> {
        self.nesting = nest(self.nesting)?;
        Ok(())
    }

    /// Leave the `:normal` [`Self::enter_normal`] entered.
    pub(crate) const fn leave_normal(&mut self) {
        self.nesting = self.nesting.saturating_sub(1);
    }

    /// The keys of a `:normal` are about to run once, on a text of `lines`.
    /// E192 when the ones inside others ran too often: then all of them end.
    pub(crate) fn count_normal_run(
        &mut self,
        lines: impl FnOnce() -> usize,
    ) -> Result<(), VimError> {
        if self.nesting <= 1 {
            self.inner_normals = InnerNormals::default();
            return Ok(());
        }
        let left = self.inner_normals.left.unwrap_or_else(|| {
            INNER_RUNS.saturating_add(lines().saturating_mul(INNER_RUNS_PER_LINE))
        });
        self.inner_normals.left = Some(left.saturating_sub(1));
        if left > 0 {
            return Ok(());
        }
        self.inner_normals.stopped = true;
        Err(VimError::NormalTooRecursive)
    }

    /// End every `:normal` that runs, and what waits behind them.
    pub(crate) const fn stop_normals(&mut self) {
        self.inner_normals.stopped = self.nesting > 0;
    }

    /// Whether every `:normal` is to end.
    pub(crate) const fn normals_stopped(&self) -> bool {
        self.inner_normals.stopped
    }

    /// [`Self::normals_stopped`], and at the top level that is done with.
    pub(crate) fn take_normals_stopped(&mut self) -> bool {
        let stopped = self.inner_normals.stopped;
        if self.nesting == 0 {
            self.inner_normals = InnerNormals::default();
        }
        stopped
    }

    /// How deep the mappings that run now are.
    pub(crate) const fn mapping_depth(&self) -> u8 {
        self.typeahead.buffer.mapping_recursion_depth()
    }

    /// Go back to a depth [`Self::mapping_depth`] gave.
    pub(crate) const fn set_mapping_depth(&mut self, depth: u8) {
        self.typeahead.buffer.set_recursion_depth(depth);
    }

    /// Take the keys that wait behind a `:normal` out of the way of its own
    /// (getchar.c `save_typebuf()`), until [`Self::restore_typeahead`].
    pub(crate) fn save_typeahead(&mut self) -> SavedTypeahead {
        SavedTypeahead {
            entries: self.typeahead.buffer.take_entries(),
            macro_stack: std::mem::take(&mut self.typeahead.macro_stack),
            macro_effect_counter: std::mem::take(&mut self.typeahead.macro_effect_counter),
            replay_depth: self.state.macros().replay_depth(),
            held_keys: std::mem::take(&mut self.host.held_keys),
            mapping_depth: self.mapping_depth(),
        }
    }

    /// Put `saved` back. The keys of the `:normal` that wait for a file
    /// request run before them.
    pub(crate) fn restore_typeahead(&mut self, mut saved: SavedTypeahead) {
        // An error in the `:normal` reset it.
        self.set_mapping_depth(self.mapping_depth().max(saved.mapping_depth));
        let left = u32::try_from(self.typeahead.macro_stack.len()).unwrap_or(u32::MAX);
        self.state
            .macros_mut()
            .set_replay_depth(saved.replay_depth.saturating_add(left));
        if let Some(first) = self.typeahead.macro_stack.first_mut() {
            first.after.append(&mut saved.entries);
        }
        self.typeahead.buffer.inject_back(saved.entries);
        saved.macro_stack.append(&mut self.typeahead.macro_stack);
        self.typeahead.macro_stack = saved.macro_stack;
        self.typeahead.macro_effect_counter = saved.macro_effect_counter;
        saved.held_keys.append(&mut self.host.held_keys);
        self.host.held_keys = saved.held_keys;
    }

    /// The key Vim gives a `:normal` that ran out of keys inside a command
    /// (getchar.c `vgetorpeek()`): `<C-c>` on a command line, or else
    /// `<Esc>`. `None` once no command waits; Visual mode stays.
    pub(crate) fn unfinished_normal_key(&self) -> Option<&'static str> {
        let mode = self.state.mode();
        if mode.is_command_line() {
            return Some("<C-c>");
        }
        let waits = mode.is_insert()
            || mode.is_replace()
            || self.state.substitute_confirm().is_some()
            || (mode.is_normal()
                && (super::key_claim::parser_holds(self.parser.state())
                    || self.state.return_to().target_mode().is_some()));
        waits.then_some("<Esc>")
    }

    /// Drop what a `:normal` that ends in Visual mode left unfinished.
    pub(crate) fn drop_unfinished_normal(&mut self) {
        self.parser.reset();
        self.cmd_buffer = None;
        self.run_tags.cmd = Tags::new();
        let _ = self.state.take_return_to();
    }

    /// Start the command line `line`. Only a line run at the top level is
    /// kept: one that `:normal` or `@:` runs is not typed (Vim keeps only a
    /// typed line). A line still waiting for the host is stored first.
    pub(super) fn begin_last_line(&mut self, line: &str, tags: &Tags) -> Effects {
        if self.nesting > 0 {
            return Effects::new();
        }
        let effects = self.store_last_line();
        self.pending_line = PendingLine {
            line: Some(VimString::from(line)),
            tags: tags.clone(),
            norms: 0,
        };
        effects
    }

    /// The line started by [`Self::begin_last_line`] ran and left `effects`;
    /// it is stored now, or once the host completed its `:normal` commands.
    pub(super) fn end_last_line(&mut self, effects: &Effects) -> Effects {
        if self.nesting > 0 {
            return Effects::new();
        }
        self.pending_line.norms = effects
            .iter()
            .filter(|effect| matches!(effect, Effect::NormCommand { .. }))
            .count();
        if self.pending_line.norms > 0 {
            return Effects::new();
        }
        self.store_last_line()
    }

    /// The host completed a `:normal` of the line waiting to be stored.
    pub(super) fn normal_completed(&mut self) -> Effects {
        if self.pending_line.norms == 0 {
            return Effects::new();
        }
        self.pending_line.norms -= 1;
        if self.pending_line.norms > 0 {
            return Effects::new();
        }
        self.store_last_line()
    }

    /// The line that runs now ran the last command line, so it is not
    /// kept ("don't keep the cmdline containing @:", `do_execreg()`).
    pub(super) fn forget_last_line(&mut self) {
        self.pending_line.line = None;
    }

    /// Store the waiting line as the last command line, in the `:`
    /// register.
    fn store_last_line(&mut self) -> Effects {
        let pending = std::mem::take(&mut self.pending_line);
        let Some(line) = pending.line else {
            return Effects::new();
        };
        self.run_tags.last_line = Some((line.clone(), pending.tags));
        let mut effects = crate::commands::ex::effects::register_ex_command(line);
        crate::execution::effect_processor::sync_effects(
            &mut self.state,
            &mut self.parser,
            effects.as_mut_slice(),
        );
        effects
    }

    /// Run the Ex command line `line` from `ctx`.
    ///
    /// `resolved_options` gives the commands the options with their local
    /// values; `mode_after` is set once a command's effects are synced. A
    /// line with `tags` goes to the judge first.
    pub(super) fn run_ex_line<D: Document>(
        &mut self,
        line: &str,
        ctx: InputContext<'_, D, Validated>,
        on_error: OnError,
        resolved_options: bool,
        mode_after: Option<Mode>,
        tags: &Tags,
    ) -> ExLineOutput {
        let verdicts = self.judge_line(line, self.nesting, tags);
        let pieces = split_ex_pipeline(line);
        let mut run = Run {
            shadow: None,
            cursor: ctx.cursor_offset_raw(),
            selection: ctx.selection(),
            resolved_options,
            mode_after,
            effects: Effects::new(),
            host_requests: SmallVec::new(),
            undo: if pieces.len() > 1 {
                UndoGroups::Merged
            } else {
                UndoGroups::Own
            },
            dot: false,
            lost: false,
            modifiers: ModifierFlags::empty(),
            global_depth: 0,
            marks: None,
            substitutions: (0, 0),
            tags: tags.clone(),
            input: ctx,
        };
        self.run_judged_pieces(&pieces, verdicts.as_deref(), on_error, &mut run);
        // The line copied the host's text when a command first changed it.
        self.whole_text_copies += u64::from(run.shadow.is_some());
        if run.undo == UndoGroups::Open {
            let mut end = Effects::new();
            end.push(Effect::EndUndoGroup { node_id: None });
            self.sync_line_effects(&mut end, &run);
            run.effects.extend(end);
        }
        if run.dot {
            self.state.set_last_ex_for_dot(Some(VimString::from(line)));
        }
        if !run.tags.is_empty()
            && run
                .effects
                .iter()
                .any(|effect| matches!(effect, Effect::NormCommand { .. }))
        {
            self.run_tags.norm_line.extend(&run.tags);
        }
        ExLineOutput {
            effects: run.effects,
            host_requests: run.host_requests,
        }
    }

    /// Run the commands of `line` one nesting level deeper, as `:g` runs
    /// them on a line or `:@r` runs a register line. Whether one gave an
    /// error.
    fn run_nested_line<D: Document>(
        &mut self,
        line: &str,
        on_error: OnError,
        run: &mut Run<'_, D>,
        verdicts: Option<&[PieceVerdict]>,
    ) -> bool {
        match self.nested(|engine| engine.run_command_list(line, on_error, run, verdicts)) {
            Ok(error) => error,
            Err(err) => self.add_line_effects(Effects::new().show_error(err), run),
        }
    }

    fn run_command_list<D: Document>(
        &mut self,
        line: &str,
        on_error: OnError,
        run: &mut Run<'_, D>,
        verdicts: Option<&[PieceVerdict]>,
    ) -> bool {
        if run.undo == UndoGroups::Own {
            run.undo = UndoGroups::Merged;
        }
        self.run_judged_pieces(&split_ex_pipeline(line), verdicts, on_error, run)
    }

    /// Run the `pieces` of a line as the judge decided. A refused piece is
    /// an error that ends the line, whatever `on_error` says. Whether one
    /// gave an error.
    fn run_judged_pieces<D: Document>(
        &mut self,
        pieces: &[std::borrow::Cow<'_, str>],
        verdicts: Option<&[PieceVerdict]>,
        on_error: OnError,
        run: &mut Run<'_, D>,
    ) -> bool {
        let mut error = false;
        for (index, piece) in pieces.iter().enumerate() {
            match verdicts.map(|verdicts| verdicts.get(index)) {
                None | Some(Some(PieceVerdict::Run)) => {}
                Some(Some(PieceVerdict::Skip)) => continue,
                Some(Some(PieceVerdict::Refuse(text))) => {
                    let refused = Effects::new().show_error(VimError::Refused(text.clone()));
                    self.add_line_effects(refused, run);
                    return true;
                }
                // Past a refusal the judge stops: nothing there runs.
                Some(None) => return error,
            }
            error |= self.run_piece(piece, run);
            if (error && on_error == OnError::Stop) || run.lost {
                break;
            }
        }
        error
    }

    /// Run one command of a line. Whether it gave an error.
    fn run_piece<D: Document>(&mut self, piece: &str, run: &mut Run<'_, D>) -> bool {
        if run.undo == UndoGroups::Open && moves_in_undo(piece, self.nesting) {
            // u_undo() and undo_time() sync undo first, so the line so far
            // is the change they undo.
            run.undo = UndoGroups::Merged;
            let mut end = Effects::new();
            end.push(Effect::EndUndoGroup { node_id: None });
            self.sync_line_effects(&mut end, run);
            run.effects.extend(end);
        }
        #[cfg(test)]
        super::cmdline_judge::seen::ran(piece, !run.tags.is_empty());
        let mut output = match &run.shadow {
            Some(doc) => self.execute_piece_on(piece, doc, run),
            None => self.execute_piece_on(piece, run.host(), run),
        };
        crate::execution::modifier_filter::apply_modifiers(&mut output.effects, run.modifiers);
        if run.global_depth > 0 {
            // The host's cursor is not on the line `:g` is at.
            for effect in output.effects.as_mut_slice() {
                if let Effect::NormCommand { at_cursor, .. } = effect {
                    *at_cursor = false;
                }
            }
        }
        if run.global_depth > 0 && output.last_ex_for_dot.is_some() {
            Self::quiet_in_global(&mut output.effects, run);
        }
        if output.last_ex_for_dot.take().is_some() {
            run.dot = true;
        }
        // `:@:` runs the last command line, with its tags.
        let mut line_tags = run.tags.clone();
        if output.ex_register == Some(RegisterName::LAST_COMMAND) {
            self.forget_last_line();
            line_tags.extend(&self.last_line_tags());
        }
        let global = output.global.take();
        let ex_lines = std::mem::take(&mut output.ex_lines);
        let modifiers = output.modifiers | run.modifiers;
        let mut error = self.finish_piece(output, run);
        if let Some(global) = global {
            let outer = std::mem::replace(&mut run.modifiers, modifiers);
            error |= self.run_global(&global, run);
            run.modifiers = outer;
        }
        let outer = std::mem::replace(&mut run.tags, line_tags);
        for line in &ex_lines {
            // flush_buffers() after an error drops the register's other lines.
            if error || run.lost {
                break;
            }
            let verdicts = self.judge_line(line, self.nesting.saturating_add(1), &run.tags);
            error |= self.run_nested_line(line, OnError::Stop, run, verdicts.as_deref());
        }
        run.tags = outer;
        error
    }

    /// Execute `piece` on `doc` at the cursor of `run`.
    fn execute_piece_on<D: Document, E: Document>(
        &mut self,
        piece: &str,
        doc: &E,
        run: &Run<'_, D>,
    ) -> ExExecutionOutput {
        let mut input = InputContext::new(doc, run.cursor)
            .validate_clamped()
            .with_providers(*run.input.providers());
        if let Some(selection) = run.selection {
            input = input.with_selection(selection);
        }
        if let Some(viewport) = run.input.viewport() {
            input = input.with_viewport(viewport);
        }
        if let Some(id) = run.input.buffer_id() {
            input = input.with_buffer_id(id);
        }
        let options = if run.resolved_options {
            &self.resolved_options
        } else {
            &self.options
        };
        let ctx = ExecutionContext::new(input, &self.state, options);
        executor_ex::execute_ex_piece(piece, self.nesting, &ctx, &mut self.host.sequencer)
    }

    /// Inside `:g`, a command that changes the text reports nothing and
    /// `:s` finding no match is no error; the counts of `:s` go to the
    /// report after the `:g` (ex_cmds.c `ex_substitute()`, misc1.c
    /// `msgmore()` with `global_busy`).
    fn quiet_in_global<D: Document>(effects: &mut Effects, run: &mut Run<'_, D>) {
        if let Some((count, lines)) = substitution_report(effects) {
            run.substitutions.0 += count;
            run.substitutions.1 += lines;
        }
        let kept: Vec<Effect> = effects
            .drain()
            .filter(|effect| {
                !matches!(
                    effect,
                    Effect::ShowInfo { .. }
                        | Effect::ShowError {
                            error: VimError::PatternNotFound(_),
                            ..
                        }
                )
            })
            .collect();
        effects.extend(kept);
    }

    /// Sync `output` to the engine, apply what it asks of the engine, follow
    /// its effects and add them to the line. Whether it gave an error.
    fn finish_piece<D: Document>(
        &mut self,
        mut output: ExExecutionOutput,
        run: &mut Run<'_, D>,
    ) -> bool {
        if run.merge_undo_groups(&mut output.effects) {
            // Each command sets '[ and '] and moves the changelist entry.
            self.state.set_change_start_mark_set(false);
            self.state.set_changelist_follow_next(true);
        }
        // The host can have moved the cursor since the last command.
        if !run.lost {
            let cursor = crate::primitives::Offset::new(run.cursor);
            self.state.set_undo_cursor_hint(cursor);
        }
        let joined = (output.changes == executor_ex::Changes::One)
            .then(|| self.state.undo_tree_mut().begin_one_change());
        self.sync_line_effects(&mut output.effects, run);
        if let Some(joined) = joined {
            self.state.undo_tree_mut().end_one_change(joined);
        }
        self.state.set_changelist_follow_next(false);
        if let Some(mode) = run.mode_after {
            self.state.set_mode(mode);
        }
        // What a tagged line defines keeps its tag, so its keys are judged.
        let trust = run.tags.strictest();
        let mut applied = self.apply_ex_output(&mut output, run.text(), trust);
        let error = output
            .effects
            .iter()
            .chain(applied.iter())
            .any(|effect| matches!(effect, Effect::ShowError { .. }));
        crate::execution::modifier_filter::apply_modifiers(
            &mut applied,
            output.modifiers | run.modifiers,
        );
        run.follow(output.effects.as_slice());
        run.follow(applied.as_slice());
        run.effects.extend(output.effects);
        run.effects.extend(applied);
        self.run_tags.note_each(&output.host_requests, &run.tags);
        run.host_requests.extend(output.host_requests);
        error
    }

    fn sync_line_effects<D: Document>(&mut self, effects: &mut Effects, run: &Run<'_, D>) {
        crate::execution::effect_processor::sync_effects_with_text(
            &mut self.state,
            &mut self.parser,
            effects.as_mut_slice(),
            Some(run.text()),
        );
    }

    /// Add `effects` to the line as a command's own.
    fn add_line_effects<D: Document>(&mut self, effects: Effects, run: &mut Run<'_, D>) -> bool {
        self.finish_piece(
            ExExecutionOutput {
                effects,
                ..ExExecutionOutput::default()
            },
            run,
        )
    }

    /// Run `:g` or `:v`: mark the lines first, then run its commands on each
    /// marked line that is left, on the text the line before left
    /// (ex_cmds.c `ex_global()`, `global_exe()`). Whether it gave an error.
    fn run_global<D: Document>(&mut self, global: &GlobalCommand, run: &mut Run<'_, D>) -> bool {
        let pattern_effects =
            Effects::new().set_search_pattern(global.pattern.as_str(), Direction::Forward);
        let error = self.add_line_effects(pattern_effects, run);
        if run.global_depth > 0 {
            return error || self.run_global_on_cursor_line(global, run);
        }
        let lines = match &run.shadow {
            Some(doc) => self.global_lines_on(global, doc, run),
            None => self.global_lines_on(global, run.host(), run),
        };
        let lines = match lines {
            Ok(lines) => lines,
            Err(err) => return self.add_line_effects(Effects::new().show_error(err), run),
        };
        if lines.is_empty() {
            // A message, not an error, outside Vim9 script (ex_global()).
            let message = if global.invert {
                format!("Pattern found in every line: {}", global.pattern)
            } else {
                format!("Pattern not found: {}", global.pattern)
            };
            return self.add_line_effects(Effects::new().show_message(message), run);
        }
        let line_count = run.text().split('\n').count();
        run.marks = Some(LineMarks::new(line_count, &lines));
        run.global_depth = 1;
        run.substitutions = (0, 0);
        let mut error = false;
        while let Some(line) = run.marks.as_mut().and_then(LineMarks::take_first) {
            // global_exe_one(): the cursor goes to the line's start.
            run.cursor = run.line_start(line).unwrap_or(run.cursor);
            // An error ends the loop once the line's commands ran.
            if self.run_nested_line(&global.commands, OnError::Continue, run, None) {
                error = true;
                break;
            }
            if run.lost {
                break;
            }
        }
        run.marks = None;
        run.global_depth = 0;
        if run.lost {
            return error;
        }
        let report = self.global_report(run, line_count);
        error | self.add_line_effects(report, run)
    }

    /// A `:g` inside `:g` runs on the cursor line only, if it matches
    /// (`ex_global()` with `global_busy`).
    fn run_global_on_cursor_line<D: Document>(
        &mut self,
        global: &GlobalCommand,
        run: &mut Run<'_, D>,
    ) -> bool {
        if global.range != ExRange::entire_file() {
            let error = VimError::GlobalRecursiveWithRange;
            return self.add_line_effects(Effects::new().show_error(error), run);
        }
        let line = run.cursor_line();
        let matches = match &run.shadow {
            Some(doc) => self.global_line_matches_on(global, line, doc, run),
            None => self.global_line_matches_on(global, line, run.host(), run),
        };
        match matches {
            Ok(matches) if matches != global.invert => {
                run.global_depth += 1;
                let error = self.run_nested_line(&global.commands, OnError::Continue, run, None);
                run.global_depth -= 1;
                error
            }
            Ok(_) => false,
            Err(err) => self.add_line_effects(Effects::new().show_error(err), run),
        }
    }

    fn global_lines_on<D: Document, E: Document>(
        &self,
        global: &GlobalCommand,
        doc: &E,
        run: &Run<'_, D>,
    ) -> Result<Vec<usize>, VimError> {
        let input = InputContext::new(doc, run.cursor).validate_clamped();
        let ctx = ExecutionContext::new(input, &self.state, &self.options);
        executor_ex::global_lines(global, &ctx)
    }

    fn global_line_matches_on<D: Document, E: Document>(
        &self,
        global: &GlobalCommand,
        line: usize,
        doc: &E,
        run: &Run<'_, D>,
    ) -> Result<bool, VimError> {
        let input = InputContext::new(doc, run.cursor).validate_clamped();
        let ctx = ExecutionContext::new(input, &self.state, &self.options);
        executor_ex::global_line_matches(global, line, &ctx)
    }

    /// The report and cursor after `:g`: the substitutions, or else the
    /// lines added or removed, when more than 'report'; after a
    /// substitution the cursor goes to the first non-blank of its line
    /// (ex_cmds.c `global_exe()`, `do_sub_msg()`; misc1.c `msgmore()`).
    fn global_report<D: Document>(&self, run: &Run<'_, D>, line_count: usize) -> Effects {
        // global_exe_one() moved the cursor without an effect.
        let mut effects = Effects::new().set_cursor(crate::primitives::Offset::new(
            run.cursor.min(run.text().len()),
        ));
        let (count, lines) = run.substitutions;
        if count > 0 {
            if let Some(start) = run.line_start(run.cursor_line()) {
                let text = run.text();
                let blank = text
                    .get(start..)
                    .unwrap_or_default()
                    .bytes()
                    .take_while(|b| matches!(b, b' ' | b'\t'))
                    .count();
                let line_end = text
                    .get(start..)
                    .and_then(|rest| rest.find('\n'))
                    .map_or(text.len(), |end| start + end);
                effects = effects.set_cursor(crate::primitives::Offset::new(
                    (start + blank).min(line_end),
                ));
            }
        }
        if count > REPORT {
            let plural = |n: usize, word: &str| {
                if n == 1 {
                    format!("{n} {word}")
                } else {
                    format!("{n} {word}s")
                }
            };
            let message = format!(
                "{} on {}",
                plural(count, "substitution"),
                plural(lines, "line")
            );
            return effects.show_message(message);
        }
        let now = run.text().split('\n').count();
        let counts = if now > line_count + REPORT {
            LineModCounts {
                added: u32::try_from(now - line_count).unwrap_or(u32::MAX),
                ..LineModCounts::default()
            }
        } else if line_count > now + REPORT {
            LineModCounts {
                deleted: u32::try_from(line_count - now).unwrap_or(u32::MAX),
                ..LineModCounts::default()
            }
        } else {
            return effects;
        };
        effects.show_info(InfoMessage::LineReport(counts))
    }
}
