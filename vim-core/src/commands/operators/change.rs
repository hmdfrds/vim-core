//! Change operator (c).
//!
//! Deletes text and enters insert mode.
//!
//! # Behavior
//!
//! - `cw` - Change word (note: cw at word boundary works like ce)
//! - `cc` - Change line
//! - `c$` - Change to end of line (same as C)
//!
//! This is essentially delete + enter insert mode.

use super::types::{extract_range_text, linewise_register, OperatorContext};
use crate::commands::CommandResult;
use crate::effects::Effects;
use crate::primitives::InsertEntryType;
use crate::primitives::{Offset, Range};

/// Open the undo group of a change. cc and c_ go to the first non-blank
/// before the operator runs (normal.c nv_lineop()), and the operator starts
/// at that or at the cursor, whichever comes first (`oap->start`). Undo
/// goes back there; when the indent is deleted too, that is not the first
/// edit.
fn begin_change_undo(
    ctx: &OperatorContext<'_>,
    kept_indent: usize,
) -> Effects<crate::effects::undo_state::UndoOpen> {
    if ctx.is_linewise()
        && kept_indent == 0
        && ctx.origin == super::types::OperatorOrigin::Motion
        && !ctx.force_applied
    {
        let text = ctx.text;
        let ls = crate::commands::helpers::line_start_for_offset(text, ctx.range.start().get());
        let le = crate::commands::helpers::line_end_for_offset(text, ls);
        let line = &text[ls..le];
        let col = crate::commands::helpers::first_non_blank_in_line(line);
        let col = if col >= line.len() && !line.is_empty() {
            crate::primitives::text_util::prev_char_boundary(line, line.len())
        } else {
            col
        };
        let cursor = ctx.cursor.get();
        let saved = if (ls..le).contains(&cursor) {
            cursor.min(ls + col)
        } else {
            ls + col
        };
        if saved > ls {
            return Effects::new()
                .set_cursor(Offset::new(saved))
                .begin_undo_force_entry();
        }
    }
    // `cV` leaves the cursor at the start of its motion.
    if ctx.is_linewise() && ctx.origin == super::types::OperatorOrigin::Motion && ctx.force_applied
    {
        return Effects::new()
            .set_cursor(ctx.cursor.min(ctx.motion_target))
            .begin_undo_force_entry();
    }
    Effects::new().begin_undo()
}

/// Execute change operator.
///
/// No traits, just functions + enum dispatch.
///
/// The undo group is left **open** (no `end_undo()`) — it is closed by
/// `exit_finalize()` when the user leaves insert mode, so that both the
/// deletion and the subsequently typed text form a single undoable atom.
pub fn execute(ctx: &OperatorContext<'_>) -> CommandResult {
    // Empty range: for charwise, just enter insert mode
    // For linewise (cc on empty line), still need to store newline in register
    if ctx.is_empty() && !ctx.is_linewise() {
        let effects = Effects::new().begin_undo().begin_insert(
            InsertEntryType::ChangeOperator,
            1,
            0,
            ctx.cursor,
        );
        return CommandResult::new(effects, ctx.cursor);
    }

    // Handle linewise on effectively empty line (stores newline in register)
    if ctx.is_empty() && ctx.is_linewise() {
        // cc on empty line: enter insert mode and route registers properly
        let register_text = "\n".to_owned();
        let effects = super::registers::route_delete_registers(
            Effects::new().begin_undo(),
            &register_text,
            ctx.motion_type,
            ctx.register,
            true,
            ctx.force_numbered_register,
        )
        .begin_insert(InsertEntryType::ChangeOperator, 1, 0, ctx.cursor);
        return CommandResult::new(effects, ctx.cursor);
    }

    // For linewise change, preserve the trailing newline visually
    // But store the full linewise text (with newline) in the register
    let mut kept_indent = 0;
    let effective_range = if ctx.is_linewise() {
        let range_text = ctx.range_text();
        let mut start_offset = ctx.range.start().get();
        let mut end_offset = ctx.range.end().get();

        // Strip trailing newline from deletion. Before an empty last line it
        // is not the last line's.
        if range_text.ends_with('\n') && !ctx.line_ends().last_line {
            end_offset = end_offset.saturating_sub(1);
        }

        // EOF backward extension fix: when changing the last line(s),
        // extend_to_full_lines may include the preceding newline separator
        // (so that a linewise delete doesn't leave a trailing \n).
        // For *change* this is wrong: we want to keep the preceding newline
        // and just replace the line content.  Detect and skip it.
        if start_offset < end_offset && ctx.line_ends().leading_break {
            start_offset += 1;
        }

        // With 'autoindent' the indent of the first line stays: skip it in
        // the deletion. Vim's op_delete() sets did_ai then, so an <Esc>
        // with nothing typed takes it away. Without 'autoindent' the whole
        // line goes.
        if ctx
            .format_options
            .is_none_or(crate::primitives::VimOptions::autoindent)
        {
            let line_text = &ctx.text[start_offset..end_offset.min(ctx.text.len())];
            let first_line = line_text.split('\n').next().unwrap_or("");
            let ws_len = first_line.len() - first_line.trim_start().len();
            start_offset += ws_len;
            kept_indent = ws_len;
        }

        Range::from_raw(start_offset, end_offset)
    } else {
        ctx.range
    };

    // Extract deleted text and normalize for register storage.
    // Uses shared linewise normalization (handles EOF separator vs blank line content).
    let raw_text = extract_range_text(ctx.text, ctx.range);
    let register_text = if ctx.is_linewise() {
        linewise_register(raw_text.as_str(), ctx.line_ends())
    } else {
        std::borrow::Cow::Owned(raw_text.to_string())
    };
    let new_cursor = Offset::new(effective_range.start().get());

    // Route to registers using shared logic
    let is_multiline = ctx.spans_multiple_lines() || ctx.is_linewise();
    let effects = super::registers::route_delete_registers(
        begin_change_undo(ctx, kept_indent),
        &register_text,
        ctx.motion_type,
        ctx.register,
        is_multiline,
        ctx.force_numbered_register,
    );

    // Undo group left OPEN — exit_finalize() will close it so the delete
    // and typed text are a single undoable atom (matching Vim behavior).
    //
    // Use Replace(range, "") instead of Delete(range) so that named marks
    // at the start of the changed region survive. Neovim's op_change keeps
    // the first line (truncating it), so marks on that line are preserved.
    // Our Delete handler calls invalidate_named_in_range which would kill
    // marks at the start; Replace does not invalidate, matching Neovim.
    let effects = effects
        .replace(effective_range, "")
        .set_cursor(new_cursor)
        .begin_insert(InsertEntryType::ChangeOperator, 1, kept_indent, new_cursor);

    CommandResult::new(effects, new_cursor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::Effect;
    use crate::primitives::{MotionType, Offset, Range};

    #[test]
    fn test_change_word() {
        let ctx = OperatorContext::new(
            "hello world",
            Range::from_raw(0, 5),
            MotionType::CharWise,
            None,
            1,
            Offset::new(0),
        );

        let result = execute(&ctx);

        // Should use begin_insert (BeginInsert effect), not SetMode
        let has_begin_insert = result
            .effects
            .iter()
            .any(|e| matches!(e, Effect::BeginInsert { .. }));
        assert!(
            has_begin_insert,
            "Change should enter insert mode via BeginInsert"
        );

        // Should have replace effect (Replace with "" preserves marks at start)
        let has_replace = result
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Replace { .. }));
        assert!(has_replace, "Change should replace text with empty string");
    }

    #[test]
    fn test_change_line() {
        let ctx = OperatorContext::new(
            "line1\nline2\n",
            Range::from_raw(0, 6),
            MotionType::LineWise,
            None,
            1,
            Offset::new(0),
        );

        let result = execute(&ctx);

        // Should use begin_insert (not SetMode)
        let has_begin_insert = result
            .effects
            .iter()
            .any(|e| matches!(e, Effect::BeginInsert { .. }));
        assert!(has_begin_insert);

        // Cursor should be at start
        assert_eq!(result.cursor.unwrap().get(), 0);
    }

    #[test]
    fn test_change_empty_range() {
        let ctx = OperatorContext::new(
            "hello",
            Range::EMPTY,
            MotionType::CharWise,
            None,
            1,
            Offset::new(0),
        );

        let result = execute(&ctx);

        // Empty range should begin_undo + begin_insert (undo group left open)
        assert_eq!(result.effects.len(), 2);
        let effects: Vec<_> = result.effects.iter().collect();
        assert!(matches!(effects[0], Effect::BeginUndoGroup { .. }));
        assert!(matches!(effects[1], Effect::BeginInsert { .. }));
    }

    #[test]
    fn test_change_has_open_undo_group() {
        let ctx = OperatorContext::new(
            "hello world",
            Range::from_raw(0, 5),
            MotionType::CharWise,
            None,
            1,
            Offset::new(0),
        );

        let result = execute(&ctx);

        // Undo group starts with BeginUndoGroup but is intentionally left OPEN —
        // exit_finalize() closes it so delete + typed text form one undoable atom.
        let effects: Vec<_> = result.effects.iter().collect();
        assert!(matches!(effects[0], Effect::BeginUndoGroup { .. }));
        assert!(
            !matches!(effects.last().unwrap(), Effect::EndUndoGroup { .. }),
            "Undo group should be left open for insert mode"
        );
    }
}
