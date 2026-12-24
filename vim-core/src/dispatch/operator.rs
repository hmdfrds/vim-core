//! Operator dispatcher.
//!
//! Maps `Grammar::Operator` to `commands::operators` implementations.
//! This is the ONLY place to update when adding operators.
//!
//! # Design
//!
//! Grammar layer has `Operator` enum for parsing.
//! Commands layer has organized implementations (delete.rs, yank.rs, etc).
//! This dispatcher bridges them via exhaustive match.
//!
//! # Adding New Operators
//!
//! 1. Add variant to `grammar::Operator` enum
//! 2. Create implementation in `commands/operators/`
//! 3. Add match arm HERE in `dispatch_operator()`

pub use crate::commands::operators::block_visual;
use crate::commands::operators::inclusivity::motion_inclusivity;
pub use crate::commands::operators::range_helpers::{adjust_eof_range, empty_textobject_result};
pub use crate::commands::operators::OperatorContext;
use crate::commands::operators::{case, change, delete, format, indent, yank};
use crate::commands::CommandResult;
use crate::effects::Effects;
use crate::grammar::types::{Motion, Operator};
use crate::primitives::{next_char_boundary, prev_char_boundary};
use crate::primitives::{MotionInclusivity, MotionType, Offset};

/// Dispatch an Operator to the appropriate implementation.
///
/// This is the **exhaustive match** for all operators.
/// Adding a new Operator variant will cause a compile error here.
///
/// No dyn traits in the hot path: exhaustive match dispatch, which is
/// inlinable and allocation-free.
///
/// # Arguments
/// * `op` - The operator from Grammar
/// * `ctx` - Operator context with text, range, register, etc.
///
/// # Returns
/// * `CommandResult` with effects to apply
#[inline]
pub fn dispatch_operator(op: Operator, ctx: &OperatorContext<'_>) -> CommandResult {
    match op {
        Operator::Delete => delete::execute(ctx),
        Operator::Change => change::execute(ctx),
        Operator::Yank => yank::execute(ctx),
        Operator::Indent => indent::execute_indent(ctx),
        Operator::Outdent => indent::execute_outdent(ctx),
        Operator::ToggleCase => case::execute_toggle_case(ctx),
        Operator::Uppercase => case::execute_uppercase(ctx),
        Operator::Lowercase => case::execute_lowercase(ctx),
        Operator::Rot13 => case::execute_rot13(ctx),
        Operator::Rot47 => case::execute_rot47(ctx),
        Operator::Format => format::execute(ctx),
        Operator::FormatKeepCursor => format::execute_keep_cursor(ctx),
        Operator::CallOperatorFunc => CommandResult::effects_only(
            Effects::new().call_operator_func(ctx.range, ctx.motion_type),
        ),
        Operator::Filter => CommandResult::effects_only(Effects::new().operator_filter(
            ctx.range,
            ctx.motion_type,
            Some(ctx.register),
        )),
        Operator::Reindent => {
            // Neovim's op_reindent (indent.c:1052-1056) sets marks:
            //   b_op_start = oap->start  (min(cursor, motion_end))
            //   b_op_end   = oap->end    (max(cursor, motion_end))
            // These are (line, col) positions from before the reindent.
            // We carry the column values so the completion handler can
            // reconstruct the correct byte offsets in the post-reindent text.
            use crate::commands::helpers::column_of;
            let start_offset = ctx.cursor.get().min(ctx.motion_target.get());
            let end_offset = ctx.cursor.get().max(ctx.motion_target.get());
            let start_col = column_of(ctx.text, start_offset);
            let end_col = column_of(ctx.text, end_offset);

            // Compute `end_line_in_range`: the number of newlines from
            // `range.start()` to `oap->end` in the original text.
            //
            // For textobjects, `motion_target` is unset (== cursor).
            // We derive the line count from the range structure:
            //   - Linewise textobjects (i{, ip, etc.): Neovim applies the
            //     exclusive-end adjustment, placing `oap->end` on the last
            //     content line — skip trailing newlines when counting.
            //   - Charwise textobjects (it with CA_NO_ADJ_OP_END): `oap->end`
            //     is at `range.end()` — count all newlines in range.
            //
            // For motions, `oap->end = max(cursor, motion_target)`.
            // Neovim's exclusive-end adjustment (ops.c:3630) decrements
            // `oap->end.lnum` when the motion is charwise-exclusive with
            // col 0 end. We detect this by checking if `end_offset ==
            // range.end()` and `end_col == 0` — meaning the range was
            // NOT linewise-expanded (paragraph motions skip
            // extend_to_full_lines) and ends exactly at a line boundary.
            let range_start = ctx.range.start().get();
            let end_line_in_range =
                if ctx.origin == crate::commands::operators::OperatorOrigin::Motion {
                    // Motion case: end_offset is max(cursor, motion_target)
                    // which precisely tracks oap->end in the original text.
                    let clamped = end_offset.min(ctx.text.len());
                    let raw_count = if clamped >= range_start {
                        ctx.text
                            .get(range_start..clamped)
                            .map_or(0, |s| s.bytes().filter(|&b| b == b'\n').count())
                    } else {
                        0
                    };
                    // Neovim exclusive-end adjustment: when the motion's
                    // end_offset coincides with range.end() and is at col 0,
                    // the exclusive-end adjustment decremented oap->end.lnum.
                    // Paragraph / display motions hit this path because they
                    // skip extend_to_full_lines (exclusive_linewise_motion).
                    if end_offset == ctx.range.end().get() && end_col == 0 && raw_count > 0 {
                        raw_count - 1
                    } else {
                        raw_count
                    }
                } else {
                    // TextObject or Visual: motion_target is unreliable.
                    // Derive end_line_in_range from the range structure.
                    let range_text = ctx
                        .text
                        .get(range_start..ctx.range.end().get().min(ctx.text.len()))
                        .unwrap_or("");
                    let n = range_text.bytes().filter(|&b| b == b'\n').count();
                    if ctx.motion_type == crate::primitives::MotionType::LineWise {
                        // Linewise (visual V, linewise textobjects): oap->end
                        // is on the last content line. The trailing '\n' terminates
                        // that line, not starting a new one.
                        if range_text.ends_with('\n') {
                            n.saturating_sub(1)
                        } else {
                            n
                        }
                    } else {
                        // Charwise (e.g., `=it` with CA_NO_ADJ_OP_END):
                        // oap->end is at range.end() — count all newlines.
                        n
                    }
                };

            // For text objects and visual, oap->start comes from the
            // range itself (not min(cursor, motion_target)). For motions,
            // oap->start = min(cursor, motion_target). This distinction
            // matters for the EOF case where range.start() includes a
            // preceding newline: start_offset correctly points to the
            // content line, while range.start() is one byte earlier.
            let start_byte_offset =
                if ctx.origin == crate::commands::operators::OperatorOrigin::Motion {
                    start_offset
                } else {
                    ctx.range.start().get()
                };

            CommandResult::effects_only(Effects::new().operator_reindent(
                ctx.range,
                ctx.motion_type,
                start_col,
                end_col,
                end_line_in_range,
                start_byte_offset,
            ))
        }
        Operator::Custom(id) => {
            if let Some(provider) = ctx.custom_operators {
                if let Some(result) = provider.compute_operator(
                    id,
                    ctx.text,
                    (ctx.range.start().get(), ctx.range.end().get()),
                    ctx.count,
                ) {
                    return match result {
                        crate::document::CustomOperatorResult::Replace(text) => {
                            CommandResult::effects_only(Effects::new().replace(ctx.range, text))
                        }
                        crate::document::CustomOperatorResult::Delete => {
                            CommandResult::effects_only(Effects::new().delete(ctx.range))
                        }
                        crate::document::CustomOperatorResult::Defer => {
                            CommandResult::effects_only(
                                Effects::new().call_operator_func(ctx.range, ctx.motion_type),
                            )
                        }
                        crate::document::CustomOperatorResult::NoOp => {
                            CommandResult::effects_only(Effects::new())
                        }
                    };
                }
            }
            CommandResult::effects_only(
                Effects::new().call_operator_func(ctx.range, ctx.motion_type),
            )
        }

        // Composed operator: apply two operators to the same range.
        //
        // Ordering policy (to avoid data loss):
        // - Non-destructive first, destructive second: apply non-destructive first,
        //   then destructive (e.g., yank first, then delete).
        // - Destructive first, non-destructive second: apply non-destructive first
        //   so it sees the original text, then apply the destructive op.
        // - Both non-destructive: apply first then second.
        // - Both destructive: rejected in `compose()`, should not reach here.
        Operator::Composed(pair) => {
            use crate::effects::Effects;
            let first = pair.first();
            let second = pair.second();
            // Validate: both-destructive is an error (should have been caught at compose()).
            if first.is_destructive() && second.is_destructive() {
                debug_assert!(
                    false,
                    "Composed with two destructive operators should be rejected"
                );
                return CommandResult::effects_only(Effects::new());
            }
            // Determine application order: non-destructive op sees original text.
            let (op_first, op_second) = if second.is_destructive() {
                // Apply non-destructive (first) then destructive (second).
                (first, second)
            } else if first.is_destructive() {
                // Apply non-destructive (second) first to see original text, then destructive (first).
                (second, first)
            } else {
                // Both non-destructive: apply in declared order.
                (first, second)
            };
            // Apply first operation.
            let r1 = dispatch_operator(op_first, ctx);
            // Apply second operation to the same range/context.
            let r2 = dispatch_operator(op_second, ctx);
            // Merge effects.
            let mut merged = r1.effects;
            merged.extend(r2.effects);
            // Use cursor from second result if available, otherwise first.
            let cursor = r2.cursor.or(r1.cursor);
            CommandResult {
                effects: merged,
                cursor,
            }
        }
    }
}

use crate::commands::operators::types::{last_in_file, whole_lines, LineEnds};
pub use crate::commands::operators::OperatorMotionInput;

/// Extend a forward word motion's range that ends in hidden lines to the
/// end of the last of them, and one that starts there to the first (ops.c
/// `do_pending_operator()`, "Include folded lines completely", but for the
/// line shown for the fold, which is text). Vim leaves a backward charwise
/// motion as it is.
fn include_hidden_lines(
    text: &str,
    cursor: usize,
    result: &mut crate::commands::operators::RangeResult,
    fold: &dyn crate::document::FoldProvider,
) {
    use crate::commands::helpers::fold_snap;
    use crate::primitives::Direction;
    let (start, end) = (result.range.start().get(), result.range.end().get());
    if result.motion_target < cursor || end <= start {
        return;
    }
    let start = fold_snap(text, start, Direction::Backward, fold);
    // The line break a range ends with is its last line's.
    let line_break = usize::from(text.get(..end).is_some_and(|t| t.ends_with('\n')));
    let last = fold_snap(text, end - line_break, Direction::Forward, fold);
    let end = end.max((last + line_break).min(text.len()));
    result.range = crate::primitives::Range::from_raw(start, end);
}

/// [`whole_lines`] with all the lines of a closed fold that `from` or `to` is
/// in (ops.c `do_pending_operator()`), for an operator given at `from`.
fn whole_lines_and_folds(
    text: &str,
    from: usize,
    to: usize,
    operator: Operator,
    fold: Option<&dyn crate::document::FoldProvider>,
) -> (crate::primitives::Range, LineEnds) {
    let caret = from;
    let (from, to) = (from.min(to).min(text.len()), from.max(to).min(text.len()));
    let (from, to) = crate::commands::helpers::whole_folds(text, from, to, fold);
    whole_lines(text, from, last_in_file(text, caret, to), operator)
}

/// Dispatch an operator applied via a motion (e.g., `dw`, `cw`, `y3j`).
///
/// Encapsulates the full flow:
/// 1. Build motion context and resolve range via `compute_motion_range`
/// 2. Apply Vim's special case of `cw`
/// 3. Force numbered registers for jump motions
/// 4. Dispatch operator
///
/// This moves business logic that was previously in executor.rs into the
/// dispatch/commands layer where it belongs.
#[inline]
pub fn dispatch_operator_with_motion(input: &OperatorMotionInput<'_>) -> CommandResult {
    use crate::commands::motions::MotionContext;
    use crate::commands::operators::range::{
        char_range, compute_motion_range_with_sticky, forward_word_kind, is_word_end, range_on_line,
    };
    use crate::dispatch::dispatch_motion;

    let operator = input.operator;
    let OperatorMotionInput {
        motion,
        count,
        register,
        text,
        cursor,
        search,
        last_find,
        options,
        ..
    } = *input;

    let word_fold = input.fold_provider.filter(|_| {
        matches!(
            motion,
            Motion::WordForward
                | Motion::WORDForward
                | Motion::WordBackward
                | Motion::WORDBackward
                | Motion::WordEnd
                | Motion::WORDEnd
                | Motion::WordEndBackward
                | Motion::WORDEndBackward
        )
    });
    let dispatch = |motion: Motion, ctx: &MotionContext<'_>| match word_fold {
        Some(fold) => {
            let providers = crate::document::Providers::new().with_fold(fold);
            dispatch_motion(motion, &ctx.clone().with_providers(providers))
        }
        None => dispatch_motion(motion, ctx),
    };

    // `cw` on a word is `ce`, but its first step stays on the last character
    // of a word (normal.c `nv_wordcmd()`). On a blank it is a plain `w`.
    let change_word = forward_word_kind(motion)
        .filter(|_| operator == Operator::Change)
        .filter(|_| {
            let c = text[cursor.get()..].chars().next();
            c.is_some_and(|c| !matches!(c, ' ' | '\t' | '\n'))
        });
    let (motion, steps) = change_word.map_or((motion, count), |kind| {
        let stays = is_word_end(text, cursor.get(), kind, options.word_char_set());
        let end = if kind.is_big() {
            Motion::WORDEnd
        } else {
            Motion::WordEnd
        };
        (end, count.max(1) - u32::from(stays))
    });

    let computed = if steps == 0 && change_word.is_some() {
        Some(char_range(text, cursor.get()))
    } else {
        compute_motion_range_with_sticky(
            text,
            cursor.get(),
            motion,
            steps,
            search,
            last_find,
            options,
            dispatch,
            input.viewport,
            input.sticky_column,
        )
    };
    // The line shown for a closed fold is text of its own: a characterwise
    // operator that starts there leaves the hidden lines alone.
    let on_shown_line = word_fold
        .filter(|_| input.force_type != Some(MotionType::LineWise))
        .filter(|_| {
            matches!(
                motion,
                Motion::WordForward | Motion::WORDForward | Motion::WordEnd | Motion::WORDEnd
            )
        })
        .and_then(|fold| crate::commands::helpers::shown_line_end(text, cursor.get(), fold))
        .and_then(|end| {
            let past = computed.as_ref()?.range.end().get();
            range_on_line(text, cursor.get(), end, past)
        });
    let stopped = on_shown_line.is_some();
    let Some(mut range_result) = on_shown_line.or(computed) else {
        let ctx = MotionContext::new(text, cursor, count, options);
        return CommandResult::effects_only(
            crate::dispatch::curswant_after_failure(motion, &ctx)
                .into_iter()
                .collect(),
        );
    };

    // Vim cancels the format operators on a motion that fails, where the
    // engine's motion stops at the edge of the buffer.
    if let Some(cancelled) = (!stopped
        && matches!(operator, Operator::Format | Operator::FormatKeepCursor))
    .then(|| {
        crate::commands::operators::format::cancel_for_failed_motion(
            text,
            cursor.get(),
            motion,
            count,
            |n| {
                compute_motion_range_with_sticky(
                    text,
                    cursor.get(),
                    motion,
                    n,
                    search,
                    last_find,
                    options,
                    dispatch,
                    input.viewport,
                    input.sticky_column,
                )
                .map(|r| r.motion_target)
            },
        )
    })
    .flatten()
    {
        return cancelled;
    }

    // Fold-aware range expansion: if either end of the range falls inside a
    // closed fold, expand to include the entire fold.
    if let Some(fold) = word_fold {
        include_hidden_lines(text, cursor.get(), &mut range_result, fold);
    } else if let Some(fold) = input.fold_provider {
        use crate::commands::helpers::fold_snap;
        use crate::primitives::Direction;
        let start = fold_snap(
            text,
            range_result.range.start().get(),
            Direction::Backward,
            fold,
        );
        let end = fold_snap(
            text,
            range_result.range.end().get(),
            Direction::Forward,
            fold,
        );
        range_result.range = crate::primitives::Range::from_raw(start, end);
    }

    let mut line_ends = None;
    // Apply motion force override (dv$, dVj, d<C-v>j)
    let motion_type = match input.force_type {
        Some(MotionType::CharWise) if forward_word_kind(motion).is_some() => {
            // `w` is inclusive when it stopped at the end of a line.
            let target = range_result.motion_target;
            // On an empty line there is no character to take.
            let on_empty_line = text.as_bytes().get(target) == Some(&b'\n');
            let end = if range_result.range.end().get() > target || on_empty_line {
                target
            } else {
                next_char_boundary(text, target).min(text.len())
            };
            let end = word_fold.filter(|_| !stopped).map_or(end, |fold| {
                use crate::commands::helpers::fold_snap;
                end.max(fold_snap(
                    text,
                    target,
                    crate::primitives::Direction::Forward,
                    fold,
                ))
            });
            range_result.range = crate::primitives::Range::from_raw(cursor.get(), end);
            MotionType::CharWise
        }
        Some(MotionType::CharWise) => {
            // v-force: toggle inclusive/exclusive per Neovim spec
            let original_inclusivity = motion_inclusivity(motion);
            match original_inclusivity {
                MotionInclusivity::Linewise => {
                    // Linewise → CharWise, no range adjustment
                    MotionType::CharWise
                }
                MotionInclusivity::Exclusive => {
                    // Exclusive → Inclusive: extend range end by 1 char
                    let extended =
                        next_char_boundary(text, range_result.range.end().get()).min(text.len());
                    range_result.range = range_result.range.with_end(Offset::new(extended));
                    MotionType::CharWise
                }
                MotionInclusivity::Inclusive => {
                    // Inclusive → Exclusive: shrink range end by 1 char
                    if range_result.range.end().get() > range_result.range.start().get() {
                        let mut shrunk = prev_char_boundary(text, range_result.range.end().get());
                        // In column 0 an exclusive end moves up to the end of
                        // the line before (`:help exclusive`).
                        if matches!(motion, Motion::WordEnd | Motion::WORDEnd)
                            && shrunk > range_result.range.start().get()
                            && text.get(..shrunk).is_some_and(|t| t.ends_with('\n'))
                            && crate::dispatch::motion::past_end(motion, text, shrunk) == shrunk
                        {
                            shrunk -= 1;
                        }
                        range_result.range = range_result.range.with_end(Offset::new(shrunk));
                    }
                    MotionType::CharWise
                }
            }
        }
        Some(MotionType::LineWise) if !motion_inclusivity(motion).is_linewise() => {
            // Whole lines, from the cursor's to the motion's, or those of the
            // match `gn` selects. The range has the motion's own whole-line
            // rules, which do not apply here.
            let (from, to) = if matches!(
                motion,
                Motion::SearchObjectForward | Motion::SearchObjectBackward
            ) {
                let end = range_result.range.end().get();
                let last = prev_char_boundary(text, end);
                (range_result.range.start().get(), last)
            } else {
                let to = match motion {
                    // At the end of the text `)` lands on the last character.
                    Motion::SentenceForward => range_result.motion_target.max(cursor.get()),
                    _ => range_result.motion_target,
                };
                let to = crate::dispatch::motion::past_end(motion, text, to);
                (cursor.get(), to)
            };
            let (lines, ends) =
                whole_lines_and_folds(text, from, to, operator, input.fold_provider);
            range_result.range = lines;
            line_ends = Some(ends);
            MotionType::LineWise
        }
        Some(force) => force,
        None => range_result.motion_type, // No force: use motion's natural type
    };

    if motion_type.is_line_wise() && line_ends.is_none() {
        if range_result.whole_lines {
            let (lines, ends) = whole_lines_and_folds(
                text,
                cursor.get(),
                range_result.motion_target,
                operator,
                input.fold_provider,
            );
            range_result.range = lines;
            line_ends = Some(ends);
        } else if range_result.range.start().get()
            == crate::commands::helpers::line_start_for_offset(
                text,
                range_result.range.start().get(),
            )
        {
            // An exclusive motion ends before the line it stops on.
            line_ends = Some(LineEnds::WITHIN);
        }
    }

    // Vi blank-line delete promotion (Neovim ops.c:742-757): when a charwise
    // delete spans multiple lines, only white space follows its end on the
    // last line, and the start is in the indent, promote to linewise.
    let (final_range, final_motion_type) = {
        use crate::commands::helpers::{
            first_non_blank_in_line, line_end_for_offset, line_of, line_start_for_offset,
        };
        // This function (dispatch_operator_with_motion) is always called for
        // motion-based operators, never visual. So origin is always Motion.
        if operator == Operator::Delete
            && motion_type == MotionType::CharWise
            && input.force_type.is_none()
        {
            let start = range_result.range.start().get();
            let end = range_result.range.end().get();
            // Ending on an empty line, an inclusive motion holds its line break.
            let last = cursor.get().max(range_result.motion_target);
            let holds_break = motion_inclusivity(motion).is_inclusive()
                && end == last + 1
                && text.as_bytes().get(last) == Some(&b'\n')
                && crate::dispatch::motion::past_end(motion, text, last) == last;
            let end = end - usize::from(holds_break);

            if line_of(text, end) > line_of(text, start) {
                let ls = line_start_for_offset(text, start);
                let le = line_end_for_offset(text, start);
                let after_end = text
                    .get(end..line_end_for_offset(text, end))
                    .unwrap_or_default();
                let in_indent = first_non_blank_in_line(&text[ls..le]) >= (start - ls);

                if after_end.trim().is_empty() && in_indent {
                    let end = last_in_file(text, cursor.get(), end);
                    let (lines, ends) = whole_lines(text, start, end, operator);
                    line_ends = Some(ends);
                    (lines, MotionType::LineWise)
                } else {
                    (range_result.range, motion_type)
                }
            } else {
                (range_result.range, motion_type)
            }
        } else {
            (range_result.range, motion_type)
        }
    };

    let mut op_ctx = OperatorContext::new(
        text,
        final_range,
        final_motion_type,
        register,
        count,
        cursor,
    )
    .with_motion_target(Offset::new(range_result.motion_target))
    .with_shiftwidth(input.shiftwidth)
    .with_tabstop(input.options.tabstop())
    .with_expandtab(input.options.expandtab())
    .with_textwidth(input.textwidth)
    .with_format_options(input.options)
    .with_commentstring(input.options.commentstring())
    .with_sticky_column(input.sticky_column)
    .with_force_applied(input.force_type.is_some())
    .with_line_ends(line_ends)
    .with_starts_in_fold(crate::commands::helpers::in_closed_fold(
        text,
        cursor.get().min(range_result.motion_target),
        input.fold_provider,
    ));

    if let Some(provider) = input.custom_operators {
        op_ctx = op_ctx.with_custom_operators(provider);
    }

    // Jump motions (%, G, gg, *, #, (, ), {, }, H/M/L) always use numbered
    // registers for deletes, even for single-line results (per :help registers)
    if motion.is_jump_motion() || matches!(motion, Motion::SearchNext | Motion::SearchPrev) {
        op_ctx = op_ctx.with_force_numbered();
    }

    // Ctrl-V force: route through block visual operator path.
    //
    // When the motion force override is BlockWise (d<C-v>j, y<C-v>k, etc.),
    // we need to treat the operation as a block rectangle, not a linear range.
    // Synthesize a SelectionRange from cursor (anchor) and motion_target (head),
    // then delegate to execute_block_operator which handles block geometry,
    // per-line column extraction, and register routing.
    if final_motion_type == MotionType::BlockWise {
        let sel =
            crate::primitives::SelectionRange::new(cursor, Offset::new(range_result.motion_target));
        return block_visual::execute_block_operator(operator, &op_ctx, &sel);
    }

    let mut result = dispatch_operator(operator, &op_ctx);

    // gn/gN operator motions: Neovim internally enters visual mode to select the
    // search match, so `<` and `>` marks are set to the match boundaries.
    // Emit SetMark effects so our engine matches Neovim behavior.
    if matches!(
        motion,
        Motion::SearchObjectForward | Motion::SearchObjectBackward
    ) {
        let mark_start = range_result.range.start();
        // Neovim's visual end mark for gn is the last included byte (inclusive),
        // which in gap-indexing is end - 1.
        let mark_end_raw = range_result.range.end().get();
        let mark_end = if mark_end_raw > 0 {
            Offset::new(prev_char_boundary(text, mark_end_raw))
        } else {
            Offset::new(0)
        };
        let mut mark_effects = Effects::new()
            .set_mark(crate::primitives::MarkName::VISUAL_START, mark_start, None)
            .set_mark(crate::primitives::MarkName::VISUAL_END, mark_end, None);
        mark_effects.extend(result.effects);
        result.effects = mark_effects;
    }

    // An operator over nothing resets curswant too (ops.c
    // `do_pending_operator()`).
    if final_range.is_empty() && !motion.is_vertical() {
        result.effects.push(crate::dispatch::reset_curswant(
            text,
            cursor,
            options.tabstop(),
        ));
    }

    result
}

/// Input context for [`dispatch_operator_line`].
///
/// Bundles the parameters needed to apply an operator to entire lines
/// (e.g., `dd`, `yy`, `cc`).
pub struct OperatorLineInput<'a> {
    /// The operator to apply (e.g., Delete, Yank, Change).
    pub operator: Operator,
    /// Repeat count (number of lines).
    pub count: u32,
    /// Target register, if specified.
    pub register: Option<crate::primitives::RegisterName>,
    /// Document text.
    pub text: &'a str,
    /// Cursor byte offset.
    pub cursor: usize,
    /// Indentation width for indent/outdent operators.
    pub shiftwidth: usize,
    /// Tab stop width for indent operators.
    pub tabstop: usize,
    /// Whether to expand tabs to spaces for indent operators.
    pub expandtab: bool,
    /// Textwidth from VimOptions. The format operators read `options`
    /// instead, so this matters only to a context built without them.
    pub textwidth: usize,
    /// Engine options, for the format operators.
    pub options: &'a crate::primitives::VimOptions,
    /// Comment string for commentary operator (e.g., `"# %s"` for GDScript).
    pub commentstring: &'a str,
    /// Custom operator provider for `Operator::Custom(id)`.
    pub custom_operators: Option<&'a dyn crate::document::CustomOperatorProvider>,
    /// Sticky column (curswant) for linewise delete cursor placement.
    ///
    /// After a linewise delete (`dd`), Neovim uses `coladvance(curswant)` to
    /// position the cursor on the surviving line, preserving the virtual column.
    /// Without this, the cursor falls back to the range start column.
    pub sticky_column: Option<crate::primitives::VirtualColumn>,
    /// Fold provider, for the cursor after an undo. The lines are those of the
    /// count, not whole closed folds.
    pub fold_provider: Option<&'a dyn crate::document::FoldProvider>,
}

/// Dispatch an operator applied to lines (e.g., `dd`, `yy`, `cc`).
///
/// Handles the empty-buffer special case and EOF range extension for delete.
#[inline]
pub fn dispatch_operator_line(input: &OperatorLineInput<'_>) -> CommandResult {
    use crate::commands::operators::range::compute_linewise_range;
    use crate::commands::operators::registers::route_empty_buffer_registers;
    use crate::primitives::Offset;

    let operator = input.operator;
    let OperatorLineInput {
        count,
        register,
        text,
        cursor,
        shiftwidth,
        textwidth,
        options,
        commentstring,
        ..
    } = *input;

    // Special case: dd/yy on empty buffer
    if text.is_empty() && matches!(operator, Operator::Delete | Operator::Yank) {
        return CommandResult::effects_only(route_empty_buffer_registers(operator, register));
    }

    let range_result = compute_linewise_range(text, cursor, count);

    // Neovim rule: when N>> or Ndd with count > 1 and cursor is on the
    // last line, cursor_down(count-1) fails and the operation is a no-op.
    // This prevents `3>>` on the last line from indenting that single line.
    if count > 1 {
        let cursor_line = crate::commands::helpers::line_of(text, cursor);
        let end = last_in_file(text, cursor, text.len());
        if cursor_line >= crate::commands::helpers::line_of(text, end) {
            // On the last line with count > 1: no-op
            return CommandResult::empty(Offset::new(cursor));
        }
    }

    let last = crate::commands::helpers::line_of(text, cursor) + (count as usize).max(1) - 1;
    let to = crate::commands::helpers::line_start(text, last).unwrap_or(text.len());
    let to = last_in_file(text, cursor, to);
    let (range, line_ends) = whole_lines(text, cursor, to, operator);

    // For case operators (gUU, guu, g~~, g??), Neovim moves cursor to the
    // first non-blank character of the line (beginline(BL_WHITE|BL_FIX)).
    // We compute that offset and pass it as motion_target so that the
    // `min(cursor, motion_target)` in case.rs produces the correct result.
    //
    // For Reindent (`==`), Neovim's `nv_lineop` calls
    //   `beginline(BL_WHITE | BL_FIX)` on the TARGET line (the last line
    //   in the count range). This sets oap->end.col to the first non-blank
    //   of that line, which is used for mark `]` (indent.c:1055).
    let motion_target = if matches!(
        operator,
        Operator::Uppercase
            | Operator::Lowercase
            | Operator::ToggleCase
            | Operator::Rot13
            | Operator::Rot47
    ) {
        let line_start = crate::commands::helpers::line_start_for_offset(text, cursor);
        let line_end = text[line_start..]
            .find('\n')
            .map_or(text.len(), |i| line_start + i);
        let line = &text[line_start..line_end];
        let fnb = crate::commands::helpers::first_non_blank_in_line(line);
        Offset::new(line_start + fnb)
    } else if matches!(operator, Operator::Reindent) {
        // Neovim: `_` motion with count moves cursor_down(count-1), then
        // beginline(BL_WHITE|BL_FIX) on the target line. The motion_target
        // is the first non-blank of the LAST line in the operated range.
        let end_offset = range.end().get().min(text.len());
        // Find the last line in the range. range.end() may be at or past
        // the newline of the last line, so back up to find the line start.
        let last_line_start = if end_offset > 0 {
            let search_from = end_offset
                .saturating_sub(1)
                .min(text.len().saturating_sub(1));
            crate::commands::helpers::line_start_for_offset(text, search_from)
        } else {
            0
        };
        let last_line_end = text[last_line_start..]
            .find('\n')
            .map_or(text.len(), |i| last_line_start + i);
        let last_line = &text[last_line_start..last_line_end];
        let fnb = crate::commands::helpers::first_non_blank_in_line(last_line);
        Offset::new(last_line_start + fnb)
    } else {
        Offset::new(cursor)
    };

    let mut op_ctx = OperatorContext::new(
        text,
        range,
        range_result.motion_type,
        register,
        count,
        Offset::new(cursor),
    )
    .with_motion_target(motion_target)
    .with_shiftwidth(shiftwidth)
    .with_tabstop(input.tabstop)
    .with_expandtab(input.expandtab)
    .with_textwidth(textwidth)
    .with_format_options(options)
    .with_commentstring(commentstring)
    .with_sticky_column(input.sticky_column)
    .with_line_ends(Some(line_ends))
    .with_starts_in_fold(crate::commands::helpers::in_closed_fold(
        text,
        cursor,
        input.fold_provider,
    ));

    // Format operators (gqq, gww) use text-object cursor placement:
    // cursor goes to start of range rather than preserving column.
    // Other line operators (dd, yy, >>, gUU) preserve the column via
    // cursor_after_delete/standard cursor logic and must NOT use this flag.
    if matches!(
        operator,
        Operator::Format | Operator::FormatKeepCursor | Operator::Reindent
    ) {
        op_ctx = op_ctx.with_textobject_flag();
    }

    if let Some(provider) = input.custom_operators {
        op_ctx = op_ctx.with_custom_operators(provider);
    }

    dispatch_operator(operator, &op_ctx)
}

/// Input context for [`dispatch_operator_find`].
///
/// Bundles the parameters needed to apply an operator via a find motion
/// (e.g., `dfo`, `ct;`).
pub struct OperatorFindInput<'a> {
    /// The operator to apply (e.g., Delete, Change).
    pub operator: Operator,
    /// The find command variant (f/F/t/T).
    pub cmd: crate::grammar::types::CharCommand,
    /// The target character for the find motion.
    pub char: char,
    /// Repeat count.
    pub count: u32,
    /// Target register, if specified.
    pub register: Option<crate::primitives::RegisterName>,
    /// Document text.
    pub text: &'a str,
    /// Cursor byte offset.
    pub cursor: usize,
    /// Engine options (search flags, word boundaries, etc.).
    pub options: &'a crate::primitives::VimOptions,
    /// Custom operator provider for `Operator::Custom(id)`.
    pub custom_operators: Option<&'a dyn crate::document::CustomOperatorProvider>,
}

/// Dispatch an operator applied via a find motion (e.g., `dfo`, `ct;`).
#[inline]
pub fn dispatch_operator_find(input: &OperatorFindInput<'_>) -> CommandResult {
    use crate::commands::motions::{MotionContext, MotionResult};
    use crate::commands::operators::range::compute_find_range;
    use crate::dispatch::dispatch_find;
    use crate::primitives::Offset;

    let operator = input.operator;
    let OperatorFindInput {
        cmd,
        char,
        count,
        register,
        text,
        cursor,
        options,
        ..
    } = *input;

    // Replace cannot take an operator
    if cmd == crate::grammar::types::CharCommand::Replace {
        return CommandResult::effects_only(crate::effects::Effects::new());
    }

    let motion_ctx =
        MotionContext::new(text, crate::primitives::Offset::new(cursor), count, options)
            .with_target_char(char);

    match dispatch_find(cmd, &motion_ctx) {
        Some(MotionResult::Position(target)) => {
            let range_result = compute_find_range(text, cursor, target.get());
            let mut op_ctx = OperatorContext::new(
                text,
                range_result.range,
                range_result.motion_type,
                register,
                count,
                Offset::new(cursor),
            )
            .with_motion_target(target)
            .with_shiftwidth(options.shiftwidth())
            .with_tabstop(options.tabstop())
            .with_expandtab(options.expandtab())
            .with_textwidth(options.textwidth())
            .with_format_options(options)
            .with_commentstring(options.commentstring());
            if let Some(provider) = input.custom_operators {
                op_ctx = op_ctx.with_custom_operators(provider);
            }
            dispatch_operator(operator, &op_ctx)
        }
        _ => CommandResult::effects_only(crate::effects::Effects::new()),
    }
}

/// Input context for [`dispatch_operator_mark`].
///
/// Bundles the parameters needed to apply an operator to a mark range
/// (e.g., `y'a`, `` d`b ``).
pub struct OperatorMarkInput<'a> {
    /// The operator to apply (e.g., Delete, Yank, Change).
    pub operator: Operator,
    /// Document text.
    pub text: &'a str,
    /// Cursor byte offset.
    pub cursor: usize,
    /// Byte offset of the target mark.
    pub mark_offset: usize,
    /// Whether the mark jump is line-wise or exact.
    pub mark_type: crate::grammar::types::MarkType,
    /// Target register, if specified.
    pub register: Option<crate::primitives::RegisterName>,
    /// Engine options, for the format operators.
    pub options: &'a crate::primitives::VimOptions,
    /// Custom operator provider for `Operator::Custom(id)`.
    pub custom_operators: Option<&'a dyn crate::document::CustomOperatorProvider>,
    /// Fold provider: `'a` takes a closed fold at either end whole.
    pub fold_provider: Option<&'a dyn crate::document::FoldProvider>,
}

/// Dispatch an operator applied to a mark range (e.g., `y'a`, `` d`b ``).
///
/// Derives `linewise` from `mark_type` internally — callers pass the raw
/// grammar type and dispatch owns the mapping policy.
#[inline]
pub fn dispatch_operator_mark(input: &OperatorMarkInput<'_>) -> CommandResult {
    use crate::commands::operators::range::compute_mark_range;
    use crate::primitives::Offset;

    let operator = input.operator;
    let OperatorMarkInput {
        text,
        cursor,
        mark_offset,
        mark_type,
        register,
        options,
        ..
    } = *input;

    let linewise = mark_type == crate::grammar::types::MarkType::JumpLine;
    let mark_result = compute_mark_range(text, cursor, mark_offset, linewise);

    let (range, line_ends) = if linewise {
        let (lines, ends) =
            whole_lines_and_folds(text, cursor, mark_offset, operator, input.fold_provider);
        (lines, Some(ends))
    } else {
        let promoted = mark_result.motion_type.is_line_wise();
        (mark_result.range, promoted.then_some(LineEnds::WITHIN))
    };

    // Per Vim docs, ` and ' motions always force numbered register usage
    // (register 1 even for sub-line deletes). See :help quote_number.
    let mut op_ctx = OperatorContext::new(
        text,
        range,
        mark_result.motion_type,
        register,
        1,
        Offset::new(cursor),
    )
    .with_line_ends(line_ends)
    .with_starts_in_fold(crate::commands::helpers::in_closed_fold(
        text,
        cursor.min(mark_offset),
        input.fold_provider,
    ))
    .with_motion_target({
        if linewise {
            // For 'a (linewise mark), motion goes to first non-blank of mark's line
            let mark_line_start =
                crate::commands::helpers::line_start_for_offset(text, mark_offset);
            let mark_line_text = text
                .get(mark_line_start..)
                .and_then(|s| s.split('\n').next())
                .unwrap_or("");
            let fnb = crate::commands::helpers::first_non_blank_in_line(mark_line_text);
            Offset::new(mark_line_start + fnb)
        } else {
            // For `a (exact mark), motion goes to exact mark position
            Offset::new(mark_offset)
        }
    })
    .with_shiftwidth(options.shiftwidth())
    .with_tabstop(options.tabstop())
    .with_expandtab(options.expandtab())
    .with_textwidth(options.textwidth())
    .with_format_options(options)
    .with_force_numbered();
    if let Some(provider) = input.custom_operators {
        op_ctx = op_ctx.with_custom_operators(provider);
    }
    dispatch_operator(operator, &op_ctx)
}

/// Input context for [`dispatch_operator_textobject`].
///
/// Bundles the parameters needed to apply an operator to a text object
/// (e.g., `diw`, `ci(`, `yap`).
pub struct OperatorTextObjectInput<'a> {
    /// The operator to apply (e.g., Delete, Yank, Change).
    pub operator: Operator,
    /// The text object to select (e.g., Word, Sentence, Paragraph).
    pub textobject: crate::grammar::types::TextObject,
    /// Repeat count.
    pub count: u32,
    /// Target register, if specified.
    pub register: Option<crate::primitives::RegisterName>,
    /// Document text.
    pub text: &'a str,
    /// Engine options (for word boundary classification, etc.).
    pub options: &'a crate::primitives::VimOptions,
    /// Cursor byte offset.
    pub cursor: usize,
    /// Indentation width for indent/outdent operators.
    pub shiftwidth: usize,
    /// Tab stop width for indent operators.
    pub tabstop: usize,
    /// Whether to expand tabs to spaces for indent operators.
    pub expandtab: bool,
    /// Textwidth from VimOptions. The format operators read `options`
    /// instead, so this matters only to a context built without them.
    pub textwidth: usize,
    /// Comment string for commentary operator.
    pub commentstring: &'a str,
    /// Capability providers (syntax, custom text objects, etc.).
    pub providers: crate::document::Providers<'a>,
    /// Custom operator provider for `Operator::Custom(id)`.
    pub custom_operators: Option<&'a dyn crate::document::CustomOperatorProvider>,
}

/// Dispatch an operator applied to a text object (e.g., `diw`, `ci(`, `yap`).
///
/// Owns the complete textobject-to-operator pipeline:
/// 1. Resolve text object with count expansion (via `dispatch_textobject_with_count`)
/// 2. Handle empty range (e.g., `di(` on `()`) → cursor-only result
/// 3. Map `linewise` flag → `MotionType`
/// 4. Adjust range for EOF (delete past end)
/// 5. Build `OperatorContext` and dispatch the operator
///
/// Returns effects-only `CommandResult`.
#[inline]
pub fn dispatch_operator_textobject(input: &OperatorTextObjectInput<'_>) -> CommandResult {
    dispatch_forced_textobject(input, None)
}

/// [`dispatch_operator_textobject`] with the `v` or `V` typed after the
/// operator, which only the word objects follow.
pub(crate) fn dispatch_forced_textobject(
    input: &OperatorTextObjectInput<'_>,
    force: Option<MotionType>,
) -> CommandResult {
    use super::textobject::{dispatch_textobject_with_count, TextObjectContext};
    use crate::commands::operators::range_helpers::{empty_textobject_result, textobject_lines};
    use crate::commands::textobjects::word;
    use crate::primitives::Offset;

    let operator = input.operator;
    let OperatorTextObjectInput {
        textobject,
        count,
        register,
        text,
        options,
        cursor,
        shiftwidth,
        textwidth,
        commentstring,
        ref providers,
        ..
    } = *input;

    let text_ctx = TextObjectContext::new(text, cursor)
        .with_providers(*providers)
        .with_options(options);
    let word = super::textobject::word_kind(textobject.kind);
    let found = if let Some(kind) = word {
        let force = force
            .filter(|force| !force.is_block_wise())
            .map(|force| word::Force {
                linewise: force.is_line_wise(),
                // `v` can leave nothing of a character. These work on its line.
                keeps_empty: !matches!(
                    operator,
                    Operator::Indent
                        | Operator::Outdent
                        | Operator::Format
                        | Operator::FormatKeepCursor
                        | Operator::Reindent
                ),
            });
        match word::word_object_for_operator(&text_ctx, textobject.scope, kind, count, force) {
            Ok(range) => Some(range),
            Err(stopped) => {
                let stopped = Offset::new(stopped);
                let effects = crate::effects::Effects::new().set_cursor(stopped);
                return CommandResult::new(effects, stopped);
            }
        }
    } else {
        dispatch_textobject_with_count(textobject, &text_ctx, count)
    };
    let Some(mut text_obj_range) = found else {
        // Vim cancels the format operators on a counted paragraph object
        // that runs out of paragraphs, and the cursor stays where it was.
        if count > 1
            && matches!(operator, Operator::Format | Operator::FormatKeepCursor)
            && textobject.kind == crate::grammar::types::TextObjectKind::Paragraph
        {
            return CommandResult::effects_only(crate::effects::Effects::new());
        }
        if count > 1 {
            // Neovim: when a counted text object can't expand enough, the operation
            // is canceled (no text change) but cursor moves to end of current line.
            // Only applies when count > 1 (not when the base text object simply
            // doesn't match, e.g. `di(` with no parens).
            let base_ctx = TextObjectContext::new(text, cursor)
                .with_providers(*providers)
                .with_options(options);
            if super::textobject::dispatch_textobject(textobject, &base_ctx).is_some() {
                let eol = crate::commands::helpers::line_end_for_offset(text, cursor);
                let last_char = if eol > 0 && !text.is_empty() {
                    crate::primitives::text_util::prev_char_boundary(text, eol)
                } else {
                    0
                };
                let new_cursor = Offset::new(last_char);
                return CommandResult::new(
                    crate::effects::Effects::new().set_cursor(new_cursor),
                    new_cursor,
                );
            }
        }
        return CommandResult::effects_only(crate::effects::Effects::new());
    };

    // Empty text object range (e.g., `di(` on `()`)
    if text_obj_range.range.is_empty() {
        return empty_textobject_result(text, operator, register, &text_obj_range);
    }

    // A word on the line shown for a closed fold ends there, as `w` does.
    if word.is_some() {
        let end = providers
            .fold
            .and_then(|fold| crate::commands::helpers::shown_line_end(text, cursor, fold))
            .filter(|&end| end > cursor && text_obj_range.range.end().get() > end);
        if let Some(end) = end {
            text_obj_range.range = text_obj_range.range.with_end(Offset::new(end));
            text_obj_range.linewise = false;
        }
        if operator == Operator::Delete && force.is_none() {
            text_obj_range =
                word::delete_leaves_blank_line(text, &text_obj_range).unwrap_or(text_obj_range);
        }
    }

    // Map linewise flag → MotionType
    let motion_type = if text_obj_range.linewise {
        crate::primitives::MotionType::LineWise
    } else {
        crate::primitives::MotionType::CharWise
    };

    let (range, line_ends) = if text_obj_range.linewise {
        textobject_lines(text, operator, textobject, text_obj_range.range, cursor)
    } else {
        (text_obj_range.range, None)
    };
    let mut op_ctx = OperatorContext::new(
        text,
        range,
        motion_type,
        register,
        count,
        Offset::new(cursor),
    )
    .with_shiftwidth(shiftwidth)
    .with_tabstop(input.tabstop)
    .with_expandtab(input.expandtab)
    .with_textwidth(textwidth)
    .with_format_options(options)
    .with_commentstring(commentstring)
    .with_line_ends(line_ends);
    // `V` before a word works as before a motion, from where the word starts.
    let lines_from = word
        .filter(|_| force.is_some_and(MotionType::is_line_wise))
        .and_then(|kind| {
            word::word_object_for_operator(&text_ctx, textobject.scope, kind, count, None).ok()
        });
    op_ctx = match lines_from {
        Some(object) => op_ctx
            .with_motion_target(Offset::new(object.start()))
            .with_force_applied(true),
        None => op_ctx.with_textobject_flag(),
    };
    if let Some(provider) = input.custom_operators {
        op_ctx = op_ctx.with_custom_operators(provider);
    }
    if matches!(operator, Operator::Format | Operator::FormatKeepCursor)
        && !crate::commands::operators::format::formats_text_object(textobject.kind, text, cursor)
    {
        return crate::commands::operators::format::execute_as_before(
            &op_ctx,
            operator == Operator::FormatKeepCursor,
        );
    }
    dispatch_operator(operator, &op_ctx)
}

pub use crate::commands::operators::SelectionOperatorContext;

/// Dispatch an operator on a visual selection (or dot-repeated visual range).
///
/// This is the complete visual operator pipeline:
/// 1. Dispatch the operator with the resolved range
/// 2. If live visual mode: append visual exit effects (SaveLastVisual, marks, ClearSelection)
/// 3. Set mode (Normal for non-Change operators, stay for Change)
/// 4. Set final cursor position
///
/// The execution layer should call this after resolving the selection range —
/// either from live selection or from LastVisualInfo for dot-repeat.
#[inline]
pub fn dispatch_operator_selection(ctx: &SelectionOperatorContext<'_>) -> CommandResult {
    use crate::commands::visual::selection;
    use crate::effects::Effects;
    use crate::primitives::Mode;

    // 1. Pre-set visual marks BEFORE operator effects, so that text-modifying
    //    operators (indent, etc.) trigger adjust_offsets and shift marks correctly.
    //    If marks are set AFTER the operator, they'd use stale pre-edit positions.
    let mut effects = Effects::new();
    if let Some((visual_type, ref sel)) = ctx.visual_exit {
        let exit = selection::visual_exit_with_marks(ctx.text, visual_type, sel, ctx.tabstop);
        effects.extend(exit);
    }

    // 2. Dispatch the operator (its Insert/Delete effects will adjust marks via effect_processor)
    let mut op_ctx = OperatorContext::new(
        ctx.text,
        ctx.range,
        ctx.motion_type,
        ctx.register,
        1,
        ctx.cursor_pos,
    )
    .with_shiftwidth(ctx.shiftwidth)
    .with_tabstop(ctx.tabstop)
    .with_expandtab(ctx.expandtab)
    .with_textwidth(ctx.options.textwidth())
    .with_format_options(ctx.options)
    .with_commentstring(ctx.commentstring)
    .with_sticky_column(ctx.sticky_column)
    .with_line_ends(ctx.line_ends)
    .with_from_visual();
    if let Some(provider) = ctx.custom_operators {
        op_ctx = op_ctx.with_custom_operators(provider);
    }
    let op_result = dispatch_operator(ctx.operator, &op_ctx);
    let final_cursor = op_result.cursor;
    effects.extend(op_result.effects);

    // On empty buffer, the delete operator returns without marks.
    // Neovim still sets [/] to 0 for visual delete on empty buffer.
    if ctx.text.is_empty()
        && matches!(
            ctx.operator,
            Operator::Delete | Operator::Yank | Operator::Change
        )
    {
        let zero = crate::primitives::Offset::new(0);
        effects = effects
            .set_mark(crate::primitives::MarkName::CHANGE_START, zero, None)
            .set_mark(crate::primitives::MarkName::CHANGE_END, zero, None);
    }

    // 3. Mode transition: Normal for non-Change, no mode change for Change
    let mut tail = if ctx.operator == Operator::Change {
        Effects::new()
    } else {
        Effects::new().set_mode(Mode::Normal)
    };

    // 4. Final cursor position
    if let Some(cursor) = final_cursor {
        tail = tail.set_cursor(cursor);
    }

    effects.extend(tail);
    CommandResult::effects_only(effects)
}

#[cfg(test)]
#[path = "operator_tests.rs"]
mod tests;
