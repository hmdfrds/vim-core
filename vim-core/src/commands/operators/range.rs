//! Range computation for operators.
//!
//! Computes the text range for operators based on motion or text object.
//!
//! # Algorithm
//!
//! 1. Compute target position from motion
//! 2. Create range from cursor to target
//! 3. Optionally promote charwise to linewise
//! 4. Return range and motion type

use crate::commands::motions::{MotionContext, MotionResult};
use crate::grammar::types::Motion;
use crate::primitives::{MotionType, Range, WordKind};

use super::range_helpers::{
    determine_motion_type, extend_to_full_lines, is_forward_exclusive_motion,
    maybe_promote_to_linewise,
};

/// Result of range computation.
#[derive(Debug, Clone)]
#[non_exhaustive]
#[allow(clippy::struct_excessive_bools)] // independent flags
pub struct RangeResult {
    /// The computed range.
    pub range: Range,
    /// How the range should be treated.
    pub motion_type: MotionType,
    /// Whether this was promoted from charwise to linewise.
    pub was_promoted: bool,
    /// For linewise ranges: whether this is at end of file (no trailing newline).
    /// Used by delete operator to handle preceding newline deletion.
    pub at_eof: bool,
    /// For linewise ranges: whether there is a preceding newline.
    /// Used by delete operator to handle last-line deletion.
    pub has_preceding_newline: bool,
    /// The motion target byte offset (before linewise expansion).
    /// Used by yank/case operators to compute cursor position.
    pub motion_target: usize,
    /// A linewise motion: the range is the lines from the cursor's to the
    /// target's, not one that an exclusive motion came to.
    pub whole_lines: bool,
}

impl RangeResult {
    /// Create a new range result.
    #[inline]
    #[must_use]
    pub const fn new(range: Range, motion_type: MotionType) -> Self {
        Self {
            range,
            motion_type,
            was_promoted: false,
            at_eof: false,
            has_preceding_newline: false,
            motion_target: 0,
            whole_lines: false,
        }
    }

    /// Create with promotion flag.
    #[inline]
    #[must_use]
    pub const fn promoted(range: Range, motion_type: MotionType) -> Self {
        Self {
            range,
            motion_type,
            was_promoted: true,
            at_eof: false,
            has_preceding_newline: false,
            motion_target: 0,
            whole_lines: false,
        }
    }

    /// Set the motion target offset.
    #[inline]
    #[must_use]
    pub const fn with_motion_target(mut self, target: usize) -> Self {
        self.motion_target = target;
        self
    }

    /// Create for linewise range with EOF flags.
    #[inline]
    #[must_use]
    pub const fn new_linewise(
        range: Range,
        motion_type: MotionType,
        has_preceding_newline: bool,
        at_eof: bool,
    ) -> Self {
        Self {
            range,
            motion_type,
            was_promoted: false,
            at_eof,
            has_preceding_newline,
            motion_target: 0,
            whole_lines: false,
        }
    }
}

/// Compute operator range from a motion.
///
/// # Arguments
/// * `text` - The document text
/// * `cursor` - Current cursor offset
/// * `motion` - The motion to compute
/// * `count` - The count for the motion
/// * `resolve_motion` - Closure that dispatches a motion to get a result.
///   Injected by the caller (execution layer) to avoid `commands → dispatch` dependency.
///
/// # Returns
/// * `Some(RangeResult)` if the motion succeeded
/// * `None` if the motion failed
#[allow(
    clippy::too_many_arguments,
    reason = "motion resolution requires all context pieces — splitting would obscure the dispatch contract"
)]
pub fn compute_motion_range<'text>(
    text: &'text str,
    cursor: usize,
    motion: Motion,
    count: u32,
    search: Option<(&'text str, crate::primitives::Direction)>,
    last_find: Option<crate::primitives::LastFind>,
    options: &'text crate::primitives::VimOptions,
    resolve_motion: impl Fn(Motion, &MotionContext<'_>) -> MotionResult,
    viewport: Option<crate::commands::motions::types::ViewportInfo>,
) -> Option<RangeResult> {
    compute_motion_range_with_sticky(
        text,
        cursor,
        motion,
        count,
        search,
        last_find,
        options,
        resolve_motion,
        viewport,
        None,
    )
}

/// Like [`compute_motion_range`] but accepts an optional `VirtualColumn`
/// (curswant) for vertical motions. Used by operator+motion dispatch
/// to propagate `$`-set MAXCOL through `gUgg`, `dG`, etc.
#[expect(
    clippy::too_many_arguments,
    reason = "this is the canonical motion-range entry point; all parameters are derived from independent context (text, cursor, motion, count, search, last_find, options, resolve, viewport, sticky) and bundling them would cost more than the call-site clarity it would buy"
)]
pub fn compute_motion_range_with_sticky<'text>(
    text: &'text str,
    cursor: usize,
    motion: Motion,
    count: u32,
    search: Option<(&'text str, crate::primitives::Direction)>,
    last_find: Option<crate::primitives::LastFind>,
    options: &'text crate::primitives::VimOptions,
    resolve_motion: impl Fn(Motion, &MotionContext<'_>) -> MotionResult,
    viewport: Option<crate::commands::motions::types::ViewportInfo>,
    sticky_column: Option<crate::primitives::VirtualColumn>,
) -> Option<RangeResult> {
    // Extract last_find direction before moving into context (needed for RepeatFind inclusivity)
    let last_find_direction = last_find.as_ref().and_then(|lf| lf.direction());

    // Create motion context.
    // For G/gg/%, explicit_count distinguishes d2G (line 2) from dG (last line).
    let explicit_count = count > 1
        && matches!(
            motion,
            Motion::GotoLine | Motion::GotoFirstLine | Motion::MatchingPair
        );
    let mut motion_ctx =
        MotionContext::new(text, crate::primitives::Offset::new(cursor), count, options)
            .with_explicit_count(explicit_count);
    if let Some(col) = sticky_column {
        motion_ctx = motion_ctx.with_sticky_column(col);
    }
    if let Some((pattern, forward)) = search {
        motion_ctx = motion_ctx.with_search(pattern, forward);
    }
    if let Some(last_find) = last_find {
        motion_ctx = motion_ctx.with_last_find(last_find);
    }
    if let Some(vp) = viewport {
        motion_ctx = motion_ctx.with_viewport(vp);
    }

    if let Some(kind) = forward_word_kind(motion) {
        // Where the last of `count` steps starts.
        let from = match std::num::NonZeroU32::new(count.saturating_sub(1)) {
            None => cursor,
            Some(before) => {
                let start = crate::primitives::Offset::new(cursor);
                let ctx = MotionContext::new(text, start, before.get(), options);
                match resolve_motion(motion, &ctx) {
                    MotionResult::Position(at) => at.get(),
                    _ => cursor,
                }
            }
        };
        let end = last_word_step(text, from, kind, options.word_char_set());
        return Some(word_range(text, cursor, end));
    }

    // Dispatch motion to get target position
    let result = resolve_motion(motion, &motion_ctx);

    match result {
        MotionResult::Position(target_offset) => {
            let mut target = target_offset.get();
            // For exclusive forward motions like `l` with count, the target may be
            // clamped to the last char on line. For operator purposes (e.g., `c5l`),
            // we need the unclamped position so the exclusive range covers all chars.
            // Re-dispatch with inclusive_end to get the unclamped position.
            if matches!(motion, Motion::Right | Motion::Space) && target < text.len() {
                let ctx2 = MotionContext::new(
                    text,
                    crate::primitives::Offset::new(cursor),
                    count,
                    options,
                )
                .with_inclusive_end(true);
                if let MotionResult::Position(t2) = resolve_motion(motion, &ctx2) {
                    target = t2.get();
                }
            }
            // Create range from cursor to target
            let (start, end) = if cursor <= target {
                (cursor, target)
            } else {
                (target, cursor)
            };

            // `)` that runs off the end of the buffer lands on the last
            // character and is inclusive there (Vim's nv_brace()).
            let sentence_to_end = motion == Motion::SentenceForward
                && target >= cursor
                && crate::commands::motions::sentence::close_paren_runs_off_end(&motion_ctx);

            // `}` that runs into a non-empty last line lands on its last
            // character, and Vim's findpar() makes the motion inclusive. It is
            // then an ordinary charwise motion.
            let paragraph_to_end = motion == Motion::ParagraphForward
                && target >= cursor
                && target < text.len()
                && !text.ends_with('\n')
                && crate::primitives::text_util::prev_char_boundary(text, text.len()) == target;

            // Determine motion type before inclusivity adjustment
            let motion_type = if paragraph_to_end {
                MotionType::CharWise
            } else {
                determine_motion_type(&motion)
            };

            // Some motions are classified as LineWise (for register storage) but their
            // range computation is exclusive/charwise. Skip extend_to_full_lines for these
            // so the range stays exact, while the LineWise motion_type flows to registers.
            let exclusive_linewise_motion = matches!(
                motion,
                Motion::ParagraphForward
                    | Motion::ParagraphBackward
                    | Motion::DisplayDown
                    | Motion::DisplayUp
            );

            // For linewise motions (except paragraph), extend to full lines
            let (start, end) = if motion_type.is_line_wise() && !exclusive_linewise_motion {
                extend_to_full_lines(text, start, end)
            } else {
                // Handle inclusivity for charwise motions (and paragraph motions)
                // Pass last_find direction for RepeatFind/RepeatFindReverse
                let end = if paragraph_to_end || sentence_to_end {
                    text.len()
                } else if cursor == target
                    && cursor < text.len()
                    && is_forward_exclusive_motion(&motion)
                {
                    // Vim rule: Exclusive forward motions become inclusive when cursor doesn't move.
                    // This happens for motions like `l` at end of line → delete under cursor.
                    // Backward motions at a boundary stay empty.
                    text[cursor..]
                        .chars()
                        .next()
                        .map_or(cursor, |c| cursor + c.len_utf8())
                } else {
                    adjust_for_inclusivity_with_find(text, end, &motion, last_find_direction)
                };

                (start, end)
            };

            let range = Range::from_raw(start, end);

            // Apply Neovim's exclusive-to-linewise promotion rule (:h exclusive-linewise).
            // When an exclusive motion's end is at column 0:
            //   - If start is at/before first non-blank → promote to linewise
            //   - Otherwise → back up end to end of previous line (inclusive)
            //
            // Skip for paragraph/sentence/display motions — they have their own
            // semantics (paragraph/display use charwise range but linewise register;
            // sentence is exclusive and should not promote).
            let skip_promotion = exclusive_linewise_motion
                || matches!(motion, Motion::SentenceForward | Motion::SentenceBackward);

            let is_exclusive = {
                use super::inclusivity::motion_inclusivity_with_find;
                let incl = motion_inclusivity_with_find(motion, last_find_direction);
                incl.is_exclusive()
            };

            let (final_range, final_type, promoted) = if skip_promotion {
                (range, motion_type, false)
            } else {
                maybe_promote_to_linewise(text, range, motion_type, is_exclusive)
            };

            if promoted {
                Some(RangeResult::promoted(final_range, final_type).with_motion_target(target))
            } else {
                let mut result =
                    RangeResult::new(final_range, final_type).with_motion_target(target);
                result.whole_lines = motion_type.is_line_wise() && !exclusive_linewise_motion;
                Some(result)
            }
        }
        MotionResult::PositionWithType {
            offset,
            inclusivity,
        } => {
            // Custom motion with explicit type info.
            let target = offset.get();
            let (start, end) = if cursor <= target {
                (cursor, target)
            } else {
                (target, cursor)
            };

            if inclusivity.is_linewise() {
                let (ls, le) = extend_to_full_lines(text, start, end);
                let mut result = RangeResult::new(Range::from_raw(ls, le), MotionType::LineWise)
                    .with_motion_target(target);
                result.whole_lines = true;
                Some(result)
            } else {
                // For inclusive motions, extend end by one char (like Vim inclusive motions)
                let end = if inclusivity.is_inclusive() && end < text.len() {
                    text[end..]
                        .chars()
                        .next()
                        .map_or(end, |c| end + c.len_utf8())
                } else {
                    end
                };
                Some(
                    RangeResult::new(Range::from_raw(start, end), MotionType::CharWise)
                        .with_motion_target(target),
                )
            }
        }
        MotionResult::Range { start, end } => {
            // Text-object-like range (gn/gN): bypass all inclusivity adjustments.
            // The range is exact — operator acts on [start, end) directly.
            let range = Range::from_raw(start.get(), end.get());
            let motion_type = MotionType::CharWise;
            Some(RangeResult::new(range, motion_type).with_motion_target(start.get()))
        }
        MotionResult::NeedsViewport | MotionResult::Error | MotionResult::NoMotion => None,
    }
}

/// Compute operator range for linewise operation (dd, yy, cc, etc).
///
/// # Arguments
/// * `text` - The document text
/// * `cursor` - Current cursor offset
/// * `count` - Number of lines
///
/// # Returns
/// The range covering the specified lines.
#[must_use]
pub fn compute_linewise_range(text: &str, cursor: usize, count: u32) -> RangeResult {
    // Find start of current line
    let line_start = crate::commands::helpers::line_start_for_offset(text, cursor);

    // Find end of last line
    let mut line_end = line_start;
    let mut lines_remaining = count as usize;

    for (i, c) in text[line_start..].char_indices() {
        if c == '\n' {
            lines_remaining -= 1;
            if lines_remaining == 0 {
                line_end = line_start + i + 1; // Include the newline
                break;
            }
        }
        line_end = line_start + i + c.len_utf8();
    }

    // If we hit end of file, include to the end
    if lines_remaining > 0 {
        line_end = text.len();
    }

    let at_eof = line_end >= text.len();
    let has_preceding_newline = line_start > 0;

    // Range is always [line_start, line_end) — pure line content.
    // Operators that need to handle EOF preceding newline (e.g., delete)
    // should use the at_eof and has_preceding_newline metadata.
    RangeResult::new_linewise(
        Range::from_raw(line_start, line_end),
        MotionType::LineWise,
        has_preceding_newline,
        at_eof,
    )
}

/// Compute operator range from a find motion (f/F/t/T).
///
/// Find motions are always charwise and inclusive of the target character.
/// This function handles the inclusive range computation for operators.
///
/// # Arguments
/// * `text` - The document text  
/// * `cursor` - Current cursor offset
/// * `target` - Target position from find motion
///
/// # Returns
/// * `RangeResult` with the inclusive range
#[must_use]
pub fn compute_find_range(text: &str, cursor: usize, target: usize) -> RangeResult {
    if cursor <= target {
        // Forward find: range [cursor, target+1) — inclusive of target char
        let final_end = if target < text.len() {
            text[target..]
                .chars()
                .next()
                .map_or(target, |c| target + c.len_utf8())
        } else {
            target
        };
        RangeResult::new(Range::from_raw(cursor, final_end), MotionType::CharWise)
    } else {
        // Backward find: range [target, cursor) — exclusive of cursor char
        RangeResult::new(Range::from_raw(target, cursor), MotionType::CharWise)
    }
}

/// The word kind of `w` and `W`, `None` for any other motion.
pub(crate) const fn forward_word_kind(motion: Motion) -> Option<WordKind> {
    match motion {
        Motion::WordForward => Some(WordKind::Word),
        Motion::WORDForward => Some(WordKind::WORD),
        _ => None,
    }
}

fn is_line_end(text: &str, at: usize) -> bool {
    matches!(text.as_bytes().get(at), None | Some(b'\n'))
}

/// The start of the character after the one at `at`. Vim's cursor does not
/// stop on combining marks (mbyte.c `mb_ptr2len()`).
fn after_char(text: &str, at: usize) -> usize {
    use crate::primitives::is_combining_mark;
    let mut chars = text[at..].char_indices().skip(1);
    chars
        .find(|&(_, c)| !is_combining_mark(c))
        .map_or(text.len(), |(i, _)| at + i)
}

/// Where the last step of `w` with an operator ends when it starts at
/// `from`: at the end of the line at the latest, but for a step from an
/// empty line (textobject.c `fwd_word()` with `eol` and `count == 0`).
fn last_word_step(
    text: &str,
    from: usize,
    kind: WordKind,
    word_chars: &crate::primitives::WordCharSet,
) -> usize {
    use crate::commands::helpers::CharClass;
    if is_line_end(text, from) {
        return (from + 1).min(text.len());
    }
    let class_at = |at: usize| {
        text[at..]
            .chars()
            .next()
            .map(|c| CharClass::classify(c, kind, word_chars))
    };
    let skip = |mut at: usize, class: Option<CharClass>| {
        while !is_line_end(text, at) && class_at(at) == class {
            at = after_char(text, at);
        }
        at
    };
    let blank = Some(CharClass::Whitespace);
    let class = class_at(from);
    let mut at = after_char(text, from);
    if class != blank {
        at = skip(at, class);
    }
    skip(at, blank)
}

/// The range of an operator with `w` from `cursor` to `end`. At a line's end
/// the motion is inclusive of its last character (normal.c
/// `adjust_cursor()`), and `motion_target` is that character.
fn word_range(text: &str, cursor: usize, end: usize) -> RangeResult {
    let range = Range::from_raw(cursor, end);
    if end > cursor && is_line_end(text, end) && !text[..end].ends_with('\n') {
        let last = crate::primitives::text_util::prev_char_boundary(text, end);
        return RangeResult::new(range, MotionType::CharWise).with_motion_target(last);
    }
    let (range, motion_type, promoted) =
        maybe_promote_to_linewise(text, range, MotionType::CharWise, true);
    let result = if promoted {
        RangeResult::promoted(range, motion_type)
    } else {
        RangeResult::new(range, motion_type)
    };
    result.with_motion_target(end)
}

/// The range of a forward word motion from `cursor` that has to stop at
/// `line_end`, the end of its line, and went on to `past`. `None` when it
/// stopped there itself. On an empty line it is what one `w` takes.
pub(crate) fn range_on_line(
    text: &str,
    cursor: usize,
    line_end: usize,
    past: usize,
) -> Option<RangeResult> {
    let empty = cursor == line_end && (cursor == 0 || text[..cursor].ends_with('\n'));
    let end = if empty {
        (line_end + 1).min(text.len())
    } else {
        line_end
    };
    (past > end).then(|| word_range(text, cursor, end))
}

/// Whether the character at `cursor` is the last of its word, where the
/// first step of `cw` stays (textobject.c `end_word()` with `stop`).
pub(crate) fn is_word_end(
    text: &str,
    cursor: usize,
    kind: WordKind,
    word_chars: &crate::primitives::WordCharSet,
) -> bool {
    use crate::commands::helpers::CharClass;
    let class_at = |at: usize| {
        text[at..]
            .chars()
            .next()
            .map(|c| CharClass::classify(c, kind, word_chars))
    };
    let next = after_char(text, cursor);
    is_line_end(text, next) || class_at(next) != class_at(cursor)
}

/// The range of `cw` that stays on the character at `cursor`.
pub(crate) fn char_range(text: &str, cursor: usize) -> RangeResult {
    RangeResult::new(
        Range::from_raw(cursor, after_char(text, cursor)),
        MotionType::CharWise,
    )
    .with_motion_target(cursor)
}

/// Result of mark range computation.
#[derive(Debug, Clone)]
pub struct MarkRangeResult {
    /// The computed operator range.
    pub range: Range,
    /// Whether the range is linewise or charwise.
    pub motion_type: MotionType,
}

/// Compute operator range from a mark position.
///
/// Pure computation: orders cursor/mark offsets and optionally expands to
/// full line boundaries for linewise marks (e.g., `y'a` vs `` y`a ``).
#[must_use]
pub fn compute_mark_range(
    text: &str,
    cursor: usize,
    mark_offset: usize,
    linewise: bool,
) -> MarkRangeResult {
    use crate::commands::helpers::{line_of, line_start};

    let (start, end) = if cursor <= mark_offset {
        (cursor, mark_offset)
    } else {
        (mark_offset, cursor)
    };

    if linewise {
        // Expand to full line boundaries
        let start_line = line_of(text, start);
        let end_line = line_of(text, end);
        let ls = line_start(text, start_line).unwrap_or(0);
        // Use line_start of next line to get end including newline
        let le = line_start(text, end_line + 1).unwrap_or(text.len());
        MarkRangeResult {
            range: Range::from_raw(ls, le),
            motion_type: MotionType::LineWise,
        }
    } else {
        // Backtick marks are exclusive motions. Apply the same
        // exclusive-to-linewise promotion as regular motions: if the range
        // end is at column 0 and start is at or before the first non-blank,
        // promote to linewise (see :h exclusive-linewise).
        let (final_range, final_type, _promoted) = super::range_helpers::maybe_promote_to_linewise(
            text,
            Range::from_raw(start, end),
            MotionType::CharWise,
            true, // backtick marks are exclusive
        );
        MarkRangeResult {
            range: final_range,
            motion_type: final_type,
        }
    }
}

/// Adjust end position for motion inclusivity.
///
/// Vim motions are either:
/// - **Exclusive**: End position is NOT included (w, b, $, 0, h, l)
/// - **Inclusive**: End position IS included (e, ge)
///
/// For operators, exclusive motions already point to the first char NOT deleted,
/// so we don't add. Inclusive motions point to the last char TO delete, so we
/// must add the character width.
fn adjust_for_inclusivity_with_find(
    text: &str,
    end: usize,
    motion: &Motion,
    last_find_direction: Option<crate::primitives::FindDirection>,
) -> usize {
    use super::inclusivity::motion_inclusivity_with_find;

    let inclusivity = motion_inclusivity_with_find(*motion, last_find_direction);

    // Linewise motions are handled separately by extend_to_full_lines
    // For charwise: inclusive extends by one char, exclusive doesn't
    let is_inclusive = inclusivity.is_inclusive();

    if is_inclusive && end < text.len() {
        // Move end past the current char (exclusive end)
        let next_char_boundary = text[end..]
            .chars()
            .next()
            .map_or(end, |c| end + c.len_utf8());
        next_char_boundary
    } else {
        end
    }
}

#[cfg(test)]
#[path = "range_tests.rs"]
mod tests;
