//! Per-cursor re-execution for content-dependent multi-cursor commands.
//!
//! When a command's effects depend on the buffer content at the cursor position
//! (content-dependent), the algebraic rebase approach produces incorrect results
//! because it copies the primary cursor's replacement text verbatim to all
//! secondary cursors. This module implements the alternative: executing the
//! command independently at each cursor against the original (T0) document text.
//!
//! # Architecture: hybrid approach
//!
//! The dispatch in `execute_effect_plan` uses three paths:
//!
//! 1. **Per-cursor re-execution** (this module): for content-dependent commands.
//! 2. **Algebraic rebase** (`multi_cursor.rs`): for position-independent commands.
//! 3. **Single cursor / global-only**: no replication needed.
//!
//! # Correctness
//!
//! Cursors run in descending offset order, so an edit moves only the offsets
//! of cursors that are done. They run on the text before the command, except
//! where the edits of two cursors meet: see `VimEngine::execute_per_cursor`.

use super::VimEngine;
use crate::document::Document;
use crate::effects::undo_intent::UndoIntent;
use crate::effects::{Effect, Effects};
use crate::execution::{ExecutionContext, InputContext, Validated};
use crate::grammar::Command;
use crate::primitives::byte_delta;
use crate::primitives::{
    MotionType, Offset, RegisterName, SelectionRange, Selections, UndoCursorStrategy,
};
use crate::state::CursorPlace;
use crate::VimString;

/// Result of per-cursor re-execution.
pub(super) struct PerCursorResult {
    /// Merged effects from all cursors. Undo markers are stripped;
    /// the caller uses `undo_intent` to materialise them at the
    /// single wrapping point.
    pub effects: Effects,
    /// Where every cursor ends.
    pub cursor_ends: Vec<CursorEnd>,
    /// Consolidated multi-entry register to apply after `process_effects`.
    pub register_override: Option<PerCursorRegisterOverride>,
    /// Undo lifecycle intent of the command, from the primary cursor unless
    /// it failed there.
    pub undo_intent: UndoIntent,
    /// Where an undo and a redo put each cursor.
    pub places: Vec<CursorPlace>,
    /// How often the whole text was copied.
    pub text_copies: u64,
}

/// Where one cursor ends, before the edits at the cursors below it.
#[derive(Clone, Copy, Debug)]
pub(super) struct CursorEnd {
    /// Its place in the selections before the command.
    pub index: usize,
    pub head: Offset,
    /// The other end of the area the command set, if it set one.
    pub anchor: Option<Offset>,
    /// How far its edits shift the cursors above it.
    pub delta: i64,
}

/// What one cursor gives a register.
struct RegisterPart {
    index: usize,
    name: RegisterName,
    text: VimString,
    motion_type: MotionType,
    /// How much of `text` this cursor deleted itself, when a cursor above it
    /// deleted the rest.
    own: usize,
}

/// The edits at the cursors above the current one.
#[derive(Clone, Copy)]
struct EditsAbove {
    start: usize,
    end: usize,
    /// When the end of the text changed: where the edits of a cursor on the
    /// line before end, after the line break that may have gone too.
    text_end: Option<usize>,
}

/// Consolidated register data from per-cursor re-execution.
pub(super) struct PerCursorRegisterOverride {
    /// Per-register consolidated content: `(register_name, multi_entry_content)`.
    pub pairs: Vec<(RegisterName, crate::primitives::RegisterContent)>,
}

impl VimEngine {
    /// Runs `command` at each cursor, from the bottom up, and merges the
    /// effects.
    ///
    /// A cursor runs on the text before the command, which the edits above it
    /// leave alone up to its own. Where its edits reach into theirs, it runs
    /// on the text as they left it instead (`runs_after`). A put takes the
    /// part of the register that belongs to its cursor, and the registers a
    /// command writes get one part for each cursor.
    pub(super) fn execute_per_cursor<D: Document>(
        &self,
        command: &Command,
        ctx: &InputContext<'_, D, Validated>,
        selections: &Selections,
    ) -> PerCursorResult {
        let is_positional = super::super::multi_cursor::is_positional_effect;

        let mut all_effects: Vec<Effect> = Vec::new();
        let mut cursor_ends: Vec<CursorEnd> = Vec::new();
        let mut register_parts: Vec<RegisterPart> = Vec::new();

        let mut cursors_desc: Vec<(usize, &SelectionRange)> =
            selections.iter().enumerate().collect();
        cursors_desc.sort_by_key(|&(_, sel)| std::cmp::Reverse(sel.head().get()));

        let last_cursor_idx = cursors_desc.len().saturating_sub(1);
        let original_primary_idx = selections.primary_index();
        let mut undo_intent = UndoIntent::None;
        let mut other_undo_intent = UndoIntent::None;
        let mut first_error_emitted = false;

        let mut outputs: Vec<Effects> = Vec::with_capacity(cursors_desc.len());
        let mut strategies = vec![UndoCursorStrategy::FirstEdit; cursors_desc.len()];
        let mut first_edits: Vec<Option<Offset>> = vec![None; cursors_desc.len()];
        for (i, &(sel_idx, sel_range)) in cursors_desc.iter().enumerate() {
            let output_i =
                self.execute_at_cursor(command, ctx, ctx.doc(), sel_range, last_cursor_idx - i);
            if sel_idx == original_primary_idx {
                undo_intent = output_i.undo_intent;
            } else if output_i.undo_intent.has_undo_group() {
                other_undo_intent = output_i.undo_intent;
            }
            if let (Some(strategy), Some(own)) =
                (strategies.get_mut(sel_idx), output_i.undo_intent.strategy())
            {
                *strategy = own;
            }
            outputs.push(output_i.effects);
        }
        let dropped = cursors_swallowed_by_insert_entry(&cursors_desc, &outputs);

        let text = ctx.doc().text();
        let mut above: Option<EditsAbove> = None;
        // The text as the cursors above left it, once a cursor needs it.
        let mut working: Option<super::shadow_document::OwnedDocument> = None;
        let mut text_copies = 0;

        for (i, (&(sel_idx, sel_range), mut effects_i)) in
            cursors_desc.iter().zip(outputs).enumerate()
        {
            if dropped.get(i).copied().unwrap_or(false) {
                continue;
            }
            let rerun = above.is_some_and(|above| runs_after(effects_i.as_slice(), &above));
            if rerun {
                if working.is_none() {
                    settle_ends(&mut cursor_ends);
                    text_copies += 1;
                }
                let doc = working.get_or_insert_with(|| {
                    let mut doc = super::shadow_document::OwnedDocument::new(text);
                    apply_edits(&mut doc, &all_effects);
                    doc
                });
                effects_i = self
                    .execute_at_cursor(command, ctx, doc, sel_range, last_cursor_idx - i)
                    .effects;
            }
            let text_len = working.as_ref().map_or(text.len(), |doc| doc.text().len());

            if let Some(first) = first_edits.get_mut(sel_idx) {
                *first = first_edit(effects_i.as_slice());
            }

            let first_effect = all_effects.len();
            let mut head = sel_range.head();
            let mut anchor = None;
            let mut delta: i64 = 0;
            let mut edits_above = above;
            let mut own = usize::MAX;
            let first_part = register_parts.len();

            for effect in effects_i.as_slice() {
                match effect {
                    Effect::SetCursor { offset } => head = *offset,
                    Effect::SetSelection { anchor: a, .. } => anchor = Some(*a),
                    _ => {}
                }
                if matches!(
                    effect,
                    Effect::BeginUndoGroup { .. } | Effect::EndUndoGroup { .. }
                ) {
                    continue;
                }
                if let Effect::SetRegister {
                    name,
                    text,
                    motion_type,
                } = effect
                {
                    register_parts.push(RegisterPart {
                        index: sel_idx,
                        name: *name,
                        text: text.clone(),
                        motion_type: *motion_type,
                        own: usize::MAX,
                    });
                    continue;
                }

                if is_positional(effect) {
                    let mut effect = effect.clone();
                    if let Some((start, end)) = mutation_range(&effect) {
                        if let Some(over) =
                            above.filter(|a| !rerun && start < a.end && end > a.start)
                        {
                            // Two cursors want the same text gone, or changed.
                            own = over.start.saturating_sub(start);
                            if own == 0 || !matches!(effect, Effect::Delete { .. }) {
                                own = 0;
                                continue;
                            }
                            effect = Effect::Delete {
                                range: crate::primitives::Range::from_raw(start, over.start),
                            };
                        }
                        let text_end = (!matches!(effect, Effect::Replace { .. })
                            && end == text_len)
                            .then(|| {
                                let text = working.as_ref().map_or(text, |doc| doc.text());
                                let line_break = text.as_bytes().get(start) == Some(&b'\n');
                                start + usize::from(line_break)
                            });
                        if edits_above.is_none_or(|edits| start < edits.start) {
                            edits_above = Some(EditsAbove {
                                start,
                                end,
                                text_end,
                            });
                        }
                    }
                    delta += crate::effects::algebra::compute_length_change(std::slice::from_ref(
                        &effect,
                    ));
                    all_effects.push(effect);
                } else if !first_error_emitted
                    && matches!(
                        effect,
                        Effect::ShowError { .. } | Effect::ShowWarning { .. } | Effect::Bell
                    )
                {
                    // Emit error/warning from the FIRST cursor that produces one,
                    // regardless of which cursor is primary.
                    all_effects.push(effect.clone());
                    first_error_emitted = true;
                } else if i == last_cursor_idx {
                    // Other global effects from the lowest-offset cursor (last
                    // in descending walk). Mode-entry effects like BeginInsert
                    // carry this cursor's offset.
                    all_effects.push(effect.clone());
                }
            }
            above = edits_above;
            for part in register_parts.iter_mut().skip(first_part) {
                part.own = own;
            }
            // The cursor above it deleted its text, on a text it did not run on.
            if let (true, 0, Some(taken)) = (working.is_some() && !rerun, own, cursor_ends.last()) {
                head = taken.head;
            }
            let edits = all_effects.get(first_effect..).unwrap_or_default();
            if let Some(doc) = working.as_mut() {
                apply_edits(doc, edits);
                for end in &mut cursor_ends {
                    end.head = offset_after(end.head, edits, text_len, head);
                }
                delta = 0;
            } else {
                // A cursor above can end on text that goes here, as `D` does.
                let here = Offset::new(byte_delta::shift(head.get(), -delta));
                for end in &mut cursor_ends {
                    if deletes(edits, end.head) {
                        end.head = here;
                    }
                }
            }
            cursor_ends.push(CursorEnd {
                index: sel_idx,
                head,
                anchor,
                delta,
            });
        }

        // Ascending, as the selections are.
        cursor_ends.reverse();
        register_parts.reverse();

        let register_override =
            consolidate_registers(&mut all_effects, register_parts, &heads_after(&cursor_ends));
        let after = heads_after(&cursor_ends);
        let places = selections
            .iter()
            .zip(strategies)
            .zip(first_edits)
            .enumerate()
            .map(|(index, ((cursor, strategy), edit))| {
                let after = after.iter().find(|&&(at, _)| at == index);
                CursorPlace::new(strategy, cursor.head(), edit, after.map(|&(_, head)| head))
            })
            .collect();

        // The command can fail at the primary cursor and edit at another. Only
        // an Insert entry closes a group left open.
        if !undo_intent.has_undo_group() {
            let inserts = all_effects
                .iter()
                .any(|e| matches!(e, Effect::BeginInsert { .. }));
            undo_intent = match other_undo_intent {
                UndoIntent::OpenEnded { strategy } if !inserts => UndoIntent::Closed { strategy },
                intent => intent,
            };
        }

        PerCursorResult {
            effects: all_effects.into_iter().collect(),
            cursor_ends,
            register_override,
            undo_intent,
            places,
            text_copies,
        }
    }

    /// Runs `command` in `doc` at `cursor`, the `index`th from the top.
    fn execute_at_cursor<D: Document, E: Document>(
        &self,
        command: &Command,
        ctx: &InputContext<'_, D, Validated>,
        doc: &E,
        cursor: &SelectionRange,
        index: usize,
    ) -> super::super::executor::ExecutorOutput {
        let mut ctx_i = InputContext::new(doc, cursor.head().get())
            .validate_clamped()
            .with_providers(*ctx.providers());
        // In Normal mode the cursors are no selections, and a command such as
        // `<C-a>` would take one for a Visual area.
        if self.state.mode().is_visual_or_select() {
            ctx_i = ctx_i.with_selection(*cursor);
        }
        if let Some(vp) = ctx.viewport() {
            ctx_i = ctx_i.with_viewport(vp);
        }
        if let Some(bid) = ctx.buffer_id() {
            ctx_i = ctx_i.with_buffer_id(bid);
        }
        let exec_ctx = ExecutionContext::new(ctx_i, &self.state, &self.resolved_options)
            .with_cursor_index(index);
        super::super::executor::execute(command.clone(), &exec_ctx)
    }
}

/// The places of the cursors when the command that gives `effects` at the
/// primary one does the same at each.
pub(super) fn places_of_same_edits(
    selections: &Selections,
    effects: &[Effect],
    strategy: UndoCursorStrategy,
) -> Vec<CursorPlace> {
    let primary = selections.primary().head().get();
    let edit = first_edit(effects);
    selections
        .iter()
        .map(|cursor| {
            let head = cursor.head();
            let by = byte_delta::delta_i64(head.get(), primary);
            let here = |at: Offset| Offset::new(byte_delta::shift(at.get(), by));
            let strategy = match strategy {
                UndoCursorStrategy::At(at) => UndoCursorStrategy::At(here(at)),
                other => other,
            };
            CursorPlace::new(strategy, head, edit.map(here), None)
        })
        .collect()
}

fn deletes(effects: &[Effect], at: Offset) -> bool {
    effects.iter().any(|effect| match effect {
        Effect::Delete { range } => range.start() <= at && at < range.end(),
        _ => false,
    })
}

fn first_edit(effects: &[Effect]) -> Option<Offset> {
    let starts = effects.iter().filter_map(mutation_range);
    starts.map(|(start, _)| Offset::new(start)).min()
}

/// Whether a cursor whose edits on the text before the command are `effects`
/// has to run on the text the cursors above it left. A deletion right before
/// theirs ends on a line they changed, or takes the last lines. A put below
/// the last line finds lines there now, and a blockwise one edits lines that
/// they did.
fn runs_after(effects: &[Effect], above: &EditsAbove) -> bool {
    let mut edits = effects.iter().filter(|e| mutation_range(e).is_some());
    let deletes_up_to_them = edits.clone().any(|e| {
        matches!(e, Effect::Delete { .. })
            && mutation_range(e)
                .is_some_and(|(_, end)| end == above.start || Some(end) == above.text_end)
    });
    let several = edits.clone().count() > 1;
    deletes_up_to_them
        || (edits.clone().all(|e| matches!(e, Effect::Insert { .. }))
            && edits.any(|e| {
                mutation_range(e).is_some_and(|(start, _)| {
                    start > above.start
                        || (start == above.start && several)
                        || Some(start) == above.text_end
                })
            }))
}

fn apply_edits(doc: &mut super::shadow_document::OwnedDocument, effects: &[Effect]) {
    for effect in effects {
        match effect {
            Effect::Insert { offset, text } => doc.apply_insert(offset.get(), text),
            Effect::Delete { range } => doc.apply_delete(range.start().get(), range.end().get()),
            Effect::Replace { range, text } => {
                doc.apply_replace(range.start().get(), range.end().get(), text);
            }
            _ => {}
        }
    }
}

/// Where `offset`, in a text of `len` bytes, is after the edits in `effects`,
/// `gone` when they delete it. The end of the text is the last line, if that
/// is empty.
fn offset_after(offset: Offset, effects: &[Effect], mut len: usize, gone: Offset) -> Offset {
    let mut at = offset.get();
    for effect in effects {
        let Some((start, end)) = mutation_range(effect) else {
            continue;
        };
        let last = at == len && end == len && matches!(effect, Effect::Delete { .. });
        if at >= start && (at < end || last) {
            return gone;
        }
        let delta = crate::effects::algebra::compute_length_change(std::slice::from_ref(effect));
        if at >= end {
            at = byte_delta::shift(at, delta);
        }
        len = byte_delta::shift(len, delta);
    }
    Offset::new(at)
}

/// The heads of `ends`, in ascending order, after the edits at the cursors
/// below each.
fn heads_after(ends: &[CursorEnd]) -> Vec<(usize, Offset)> {
    let mut shift: i64 = 0;
    ends.iter()
        .map(|end| {
            let head = Offset::new(byte_delta::shift(end.head.get(), shift));
            shift += end.delta;
            (end.index, head)
        })
        .collect()
}

/// Moves `ends`, in descending order, to where they are in the text now.
fn settle_ends(ends: &mut [CursorEnd]) {
    let mut shift: i64 = 0;
    for end in ends.iter_mut().rev() {
        end.head = Offset::new(byte_delta::shift(end.head.get(), shift));
        shift += std::mem::take(&mut end.delta);
    }
}

/// Which cursors, in the descending order of `cursors`, to leave out of a
/// command that enters Insert mode because a cursor below them changes text
/// that overlaps theirs, as a counted `cc` or `S` on adjacent lines does.
/// Several cursors cannot type into one changed region, so the lowest one
/// keeps it and the cursors above it in that region go.
fn cursors_swallowed_by_insert_entry(
    cursors: &[(usize, &SelectionRange)],
    outputs: &[Effects],
) -> Vec<bool> {
    let mut dropped = vec![false; outputs.len()];
    let enters_insert = outputs.iter().any(|effects| {
        effects
            .as_slice()
            .iter()
            .any(|e| matches!(e, Effect::BeginInsert { .. }))
    });
    if !enters_insert {
        return dropped;
    }
    let mut kept: Vec<(usize, usize)> = Vec::new();
    for (i, (&(_, sel), effects)) in cursors.iter().zip(outputs).enumerate().rev() {
        let head = sel.head().get();
        let span = mutation_span(effects.as_slice()).unwrap_or((head, head));
        if kept.iter().any(|&(s, e)| span.0 < e && s < span.1) {
            if let Some(slot) = dropped.get_mut(i) {
                *slot = true;
            }
        } else {
            kept.push(span);
        }
    }
    dropped
}

/// The byte range from the first to the last text edit in `effects`.
pub(super) fn mutation_span(effects: &[Effect]) -> Option<(usize, usize)> {
    effects
        .iter()
        .filter_map(mutation_range)
        .fold(None, |acc: Option<(usize, usize)>, (s, e)| {
            Some(acc.map_or((s, e), |(a, b)| (a.min(s), b.max(e))))
        })
}

/// Group the register parts by name, build multi-entry `RegisterContent` for
/// each, emit `SetRegister` effects into `all_effects`, and return the
/// override data. `heads` is where each cursor ends.
fn consolidate_registers(
    all_effects: &mut Vec<Effect>,
    parts: Vec<RegisterPart>,
    heads: &[(usize, Offset)],
) -> Option<PerCursorRegisterOverride> {
    if parts.is_empty() {
        return None;
    }
    let deletes = all_effects
        .iter()
        .any(|e| matches!(e, Effect::Delete { .. } | Effect::Replace { .. }));

    // Group the parts by register name, preserving per-cursor order.
    let mut groups: Vec<(RegisterName, Vec<RegisterPart>)> = Vec::new();
    for part in parts {
        match groups.iter_mut().find(|(name, _)| *name == part.name) {
            Some((_, group)) => group.push(part),
            None => groups.push((part.name, vec![part])),
        }
    }

    // Build register overrides and emit SetRegister effects for ALL register
    // groups. process_effects needs to see the same SetRegister effects it would
    // see from single-cursor execution (UNNAMED for clipboard routing, LAST_YANK
    // for yank register, NUMBERED_1 for delete cascading, etc.).
    let mut pairs: Vec<(RegisterName, crate::primitives::RegisterContent)> = Vec::new();
    for (name, group) in groups {
        let motion_type = group.first()?.motion_type;
        let puts = puts_after(&group, heads, deletes);
        let entries = group.into_iter().map(|part| part.text).collect();
        let content =
            crate::primitives::RegisterContent::from_entries(entries, motion_type).with_puts(puts);
        // Emit primary cursor's register text so process_effects handles state
        // sync (register routing, clipboard detection, numbered cascade) the same
        // way it would for single-cursor execution.
        all_effects.push(Effect::SetRegister {
            name,
            text: VimString::from(content.entry(0)),
            motion_type,
        });
        pairs.push((name, content));
    }
    Some(PerCursorRegisterOverride { pairs })
}

/// What each cursor left after the command puts from `group`, the parts of
/// one register. A cursor that wrote nothing puts nothing. Cursors that end
/// in one place are one cursor from then on, which puts all they deleted.
fn puts_after(group: &[RegisterPart], heads: &[(usize, Offset)], deletes: bool) -> Vec<VimString> {
    let mut puts: Vec<VimString> = Vec::with_capacity(heads.len());
    let mut group = group.iter().peekable();
    let mut last_head = None;
    // The end of the last text that the cursor above deleted too.
    let mut shared = 0;
    for &(index, head) in heads {
        let part = group.next_if(|part| part.index == index);
        let text = part.map_or("", |part| part.text.as_str());
        match puts.last_mut() {
            Some(put) if last_head == Some(head) => {
                if deletes || put.is_empty() {
                    put.truncate(put.len() - shared);
                    put.push_str(text);
                }
            }
            _ => puts.push(text.into()),
        }
        shared = part.map_or(0, |part| text.len().saturating_sub(part.own));
        last_head = Some(head);
    }
    puts
}

/// Puts the cursors where a command run at each of them leaves them.
///
/// The cursors go by where they were before the command: a line broken by
/// formatting, or a long text put at one cursor, ends past where the next
/// cursor started.
///
/// With `areas`, as in Visual, a cursor keeps its area: the one the command
/// set, or else its anchor. Without it no cursor keeps an anchor, which would
/// otherwise grow into a range that swallows the cursor before it.
pub(super) fn update_selections_from_ends(
    selections: &mut Selections,
    cursor_ends: &[CursorEnd],
    areas: bool,
) {
    if cursor_ends.is_empty() {
        return;
    }
    let before = |index: usize| selections.ranges().get(index).copied();
    let mut ends = cursor_ends.to_vec();
    ends.sort_by_key(|end| before(end.index).map_or(end.head, SelectionRange::head));

    let mut primary = 0;
    let mut ranges: Vec<SelectionRange> = Vec::with_capacity(ends.len());
    for (at, ((index, head), end)) in heads_after(&ends).into_iter().zip(&ends).enumerate() {
        let anchor = end.anchor.or_else(|| {
            before(index)
                .filter(|range| range.anchor() != range.head())
                .map(SelectionRange::anchor)
        });
        ranges.push(match anchor {
            Some(anchor) if areas => SelectionRange::new(anchor, head),
            _ => SelectionRange::insert_cursor(head),
        });
        if index == selections.primary_index() {
            primary = at;
        }
    }
    *selections = Selections::from_vec(ranges, primary).normalize();
}

/// Update selections after algebraic rebase.
///
/// After `replicate_effects_precise` for PI commands, the engine's internal
/// `multi_cursor().selections()` still holds pre-command positions. This
/// function extracts SetCursor offsets from the response effects and updates
/// selections using the same cumulative delta approach.
///
/// `primary_net_delta` is the net byte delta from the primary effects BEFORE
/// replication. For PI commands, all cursor groups produce the same delta.
pub(super) fn update_selections_after_rebase(
    state: &mut crate::state::VimState,
    response: &crate::execution::response::Response,
    primary_net_delta: i64,
) {
    use crate::effects::Effect;

    let mc = state.multi_cursor();
    if !mc.is_active() {
        return;
    }
    let num_cursors = mc.selections().len();
    if num_cursors <= 1 {
        return;
    }

    // Extract per-cursor positions from the response effects.
    // SetSelection (visual mode) carries both anchor+head and is preferred.
    // SetCursor (normal mode) carries head only.
    // When both are present (visual mode produces paired SetSelection+SetCursor
    // per cursor), collect ONLY SetSelection to avoid double-counting which
    // would create 2N entries for N cursors and misalign the take(N) below.
    let mut set_selections: Vec<(Offset, Option<Offset>)> = Vec::new();
    let mut set_cursors: Vec<(Offset, Option<Offset>)> = Vec::new();
    for effect in response.effects.as_slice() {
        match effect {
            Effect::SetSelection { anchor, head, .. } => {
                set_selections.push((*head, Some(*anchor)));
            }
            Effect::SetCursor { offset } => {
                set_cursors.push((*offset, None));
            }
            _ => {}
        }
    }
    let cursor_positions = if set_selections.len() >= num_cursors {
        set_selections
    } else {
        set_cursors
    };

    // If we don't have enough positions for all cursors, fall back.
    if cursor_positions.len() < num_cursors {
        return;
    }

    // For the algebraic rebase path, the SetCursor offsets in the replicated
    // effects are in T0 coordinates. After descending-order application by
    // the host, each cursor position needs cumulative adjustment from
    // lower-offset cursor edits. Use the `update_selections_from_ends`
    // with the per-cursor net delta (uniform for PI commands).
    //
    // `primary_net_delta` is the per-cursor delta directly — no division
    // by num_cursors needed.
    //
    // For pure motions (no text edits), primary_net_delta = 0 and each
    // SetCursor IS the final position. For text-editing PI commands (dd, p),
    // the SetCursor offsets are in T0 but the cumulative delta from other
    // cursor groups shifts them.
    // Build sel_idx mapping: SetCursor offsets are in descending order
    // (matching the cursor processing order). Map them back to original
    // selection indices by sorting selections descending.
    let mc_sels = state.multi_cursor().selections();
    let mut indices_desc: Vec<usize> = (0..num_cursors).collect();
    indices_desc.sort_by_key(|&idx| std::cmp::Reverse(mc_sels.ranges()[idx].head().get()));

    // Build selection ranges directly instead of going through the delta
    // walk, to correctly handle both SetCursor (normal mode) and
    // SetSelection (visual mode) effects.
    if primary_net_delta != 0 {
        // Text-editing PI commands: apply cumulative delta walk.
        let mut ends: Vec<CursorEnd> = Vec::with_capacity(num_cursors);
        for (i, (head, _)) in cursor_positions.iter().take(num_cursors).enumerate() {
            let sel_idx = indices_desc.get(i).copied().unwrap_or(i);
            ends.push(CursorEnd {
                index: sel_idx,
                head: *head,
                anchor: None,
                delta: primary_net_delta,
            });
        }
        update_selections_from_ends(state.multi_cursor_mut().selections_mut(), &ends, true);
    } else {
        // Pure motion (net_delta=0): update each selection's HEAD from the
        // extracted positions while PRESERVING the anchor. This is critical
        // for visual mode where the anchor marks the selection start.
        let sels = state.multi_cursor().selections();
        let existing_ranges = sels.ranges().to_vec();
        let primary_idx = sels.primary_index();

        let mut new_ranges: Vec<SelectionRange> = existing_ranges.clone();
        for (i, (head, anchor_opt)) in cursor_positions.iter().take(num_cursors).enumerate() {
            let sel_idx = indices_desc.get(i).copied().unwrap_or(i);
            if sel_idx < new_ranges.len() {
                new_ranges[sel_idx] = if let Some(anchor) = anchor_opt {
                    SelectionRange::new(*anchor, *head)
                } else {
                    // Preserve existing anchor, update head only.
                    SelectionRange::new(existing_ranges[sel_idx].anchor(), *head)
                };
            }
        }

        let new_sels = Selections::from_vec(new_ranges, primary_idx);
        *state.multi_cursor_mut().selections_mut() = new_sels;
    }
}

/// Extract the byte range targeted by a text-mutating effect.
///
/// Returns `None` for non-mutating effects (SetCursor, SetMode, etc.).
fn mutation_range(effect: &Effect) -> Option<(usize, usize)> {
    match effect {
        Effect::Insert { offset, text } if !text.is_empty() => Some((offset.get(), offset.get())),
        Effect::Delete { range } if range.start() != range.end() => {
            Some((range.start().get(), range.end().get()))
        }
        Effect::Replace { range, .. } if range.start() != range.end() => {
            Some((range.start().get(), range.end().get()))
        }
        _ => None,
    }
}
