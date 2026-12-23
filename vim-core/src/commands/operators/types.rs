//! Operator context and result types.
//!
//! Core types for operator execution without traits.
//!
//! # Architecture
//!
//! No dyn traits in the hot path.
//! We use enum dispatch + plain functions, not trait objects.
//!
//! ```text
//! Command (parsed)
//!        │
//!        ▼
//! OperatorContext ─► execute_operator(enum) ─► CommandResult
//! (range, register)       (match dispatch)      (effects, cursor)
//! ```

use crate::document::CustomOperatorProvider;
use crate::grammar::types::{Motion, Operator};
use crate::primitives::RegisterName;
use crate::primitives::{MotionType, Offset, Range};
use crate::VimString;

/// Context provided to operators during execution.
///
/// Contains all information an operator needs to perform its task.
#[derive(Clone)]
#[non_exhaustive]
pub struct OperatorContext<'text> {
    /// The full document text.
    pub text: &'text str,

    /// The range to operate on (computed from motion/textobject).
    pub range: Range,

    /// How the range should be treated (char/line/block wise).
    pub motion_type: MotionType,

    /// The register to use (defaults to UNNAMED).
    pub register: RegisterName,

    /// Effective count for the operator (always >= 1).
    pub count: u32,

    /// Current cursor position (for computing final position).
    pub cursor: Offset,

    /// Whether to force numbered register usage (for search/jump motions).
    /// When true, sub-line deletes go to register '1' instead of '-'.
    pub force_numbered_register: bool,

    /// Shiftwidth for indent operators.
    pub shiftwidth: usize,

    /// Tab stop width for indent operators.
    pub tabstop: usize,

    /// Whether to expand tabs to spaces for indent operators.
    pub expandtab: bool,

    /// Textwidth for the format operators when `format_options` is `None`.
    /// With `format_options` set they read its `textwidth` instead.
    pub textwidth: usize,

    /// Commentstring for commentary operator (e.g., `"// %s"`).
    pub commentstring: &'text str,

    /// Options for the format operators (`gq`, `gw`): `textwidth`,
    /// `formatoptions`, `comments`, `tabstop`, `expandtab` and
    /// `autoindent`. Without them the format operators use the
    /// [`VimOptions`](crate::primitives::VimOptions) defaults with this
    /// context's `textwidth`, `tabstop` and `expandtab`.
    pub format_options: Option<&'text crate::primitives::VimOptions>,

    /// Custom operator provider for `Operator::Custom(id)`.
    ///
    /// When set, `dispatch_operator` queries this provider before falling
    /// back to `CallOperatorFunc`. See [`CustomOperatorProvider`].
    pub custom_operators: Option<&'text dyn CustomOperatorProvider>,
    /// Viewport info for H/M/L motions within operator contexts.
    pub viewport: Option<crate::commands::motions::types::ViewportInfo>,

    /// How the operator's range was derived (motion, text object, or visual selection).
    ///
    /// Used by:
    /// - Format operator: text objects use different cursor placement than motions
    /// - Delete operator: visual-origin linewise delete on empty text stores "\n"
    pub origin: OperatorOrigin,

    /// The motion target position (before linewise expansion).
    ///
    /// For `gu k` from (5,3): motion target = (4,3).
    /// Combined with `cursor` (the pre-motion position), this allows
    /// operators to compute `min(cursor, motion_target)` which is
    /// Neovim's `oap->start`.
    ///
    /// Defaults to `cursor` when not set (e.g., line-repeat `yy`).
    pub motion_target: Offset,

    /// Sticky column (curswant) for nosol cursor placement after linewise delete.
    ///
    /// In Neovim, linewise delete calls `beginline(BL_WHITE)` then
    /// `coladvance(curwin->w_curswant)`. When this is `Some`, linewise
    /// delete uses this virtual column instead of deriving the column
    /// from `cursor`. Set from the engine's sticky_column when the
    /// operator originates from a visual selection.
    pub sticky_column: Option<crate::primitives::VirtualColumn>,
    /// VimText tree for O(log n) queries via B+ tree summaries.
    pub tree: Option<&'text vim_text::VimText>,

    /// Set when the operator range end was adjusted from exclusive to linewise.
    ///
    /// In Vim, when a charwise exclusive motion lands on column 0, the range
    /// end is "adjusted" backward (exclusive->inclusive) or promoted to linewise.
    /// The format operator (`gq`) checks this to decide cursor placement.
    pub end_adjusted: bool,

    /// Whether a motion force override (`dv`, `dV`, `d<C-v>`) was applied.
    /// When true, Vi blank-line delete promotion is suppressed (matching
    /// Neovim's `motion_force == NUL` check in `op_delete`).
    pub force_applied: bool,

    /// What a linewise range holds beyond its text. `None` when only the text
    /// can tell.
    pub line_ends: Option<LineEnds>,

    /// Whether the first line is in a closed fold. Vim starts in column 0
    /// there.
    pub starts_in_fold: bool,

    /// Whether `virtualedit` contains "block" or "all".
    /// When true, block visual operations pad short lines with spaces.
    pub virtualedit_block: bool,
}

impl std::fmt::Debug for OperatorContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OperatorContext")
            .field("range", &self.range)
            .field("motion_type", &self.motion_type)
            .field("register", &self.register)
            .field("count", &self.count)
            .field("cursor", &self.cursor)
            .field("force_numbered_register", &self.force_numbered_register)
            .field("shiftwidth", &self.shiftwidth)
            .field("textwidth", &self.textwidth)
            .field("commentstring", &self.commentstring)
            .field("custom_operators", &self.custom_operators.is_some())
            .finish()
    }
}

impl<'text> OperatorContext<'text> {
    /// Create a new operator context.
    #[inline]
    #[must_use]
    pub fn new(
        text: &'text str,
        range: Range,
        motion_type: MotionType,
        register: Option<RegisterName>,
        count: u32,
        cursor: Offset,
    ) -> Self {
        Self {
            text,
            range,
            motion_type,
            register: register.unwrap_or(RegisterName::UNNAMED),
            count,
            cursor,
            force_numbered_register: false,
            shiftwidth: 4,          // overridden by executor via .with_shiftwidth()
            textwidth: 80,          // overridden by executor via .with_textwidth()
            commentstring: "// %s", // overridden by executor via .with_commentstring()
            format_options: None,
            custom_operators: None,
            viewport: None,
            origin: OperatorOrigin::Motion,
            motion_target: cursor,
            tabstop: 8,
            expandtab: true,
            sticky_column: None,
            tree: None,
            end_adjusted: false,
            force_applied: false,
            line_ends: None,
            starts_in_fold: false,
            virtualedit_block: false,
        }
    }

    /// Set the motion target position (before linewise expansion).
    #[inline]
    #[must_use]
    pub const fn with_motion_target(mut self, target: Offset) -> Self {
        self.motion_target = target;
        self
    }

    /// Mark this context as originating from a visual selection.
    #[inline]
    #[must_use]
    pub const fn with_from_visual(mut self) -> Self {
        self.origin = OperatorOrigin::Visual;
        self
    }

    /// Set the sticky column (curswant) for nosol cursor placement.
    #[inline]
    #[must_use]
    pub const fn with_sticky_column(
        mut self,
        col: Option<crate::primitives::VirtualColumn>,
    ) -> Self {
        self.sticky_column = col;
        self
    }

    /// Create a context for block-visual operations.
    ///
    /// Block operators use selection rectangles rather than linear ranges,
    /// so `range` is set to an empty placeholder. This avoids callers
    /// needing to synthesize a dummy `Range::from_raw(0, 0)`.
    #[inline]
    #[must_use]
    pub fn for_block(text: &'text str, register: Option<RegisterName>, cursor: Offset) -> Self {
        Self {
            text,
            range: Range::from_raw(0, 0),
            motion_type: MotionType::BlockWise,
            register: register.unwrap_or(RegisterName::UNNAMED),
            count: 1,
            cursor,
            force_numbered_register: false,
            shiftwidth: 4,          // overridden by executor via .with_shiftwidth()
            textwidth: 80,          // overridden by executor via .with_textwidth()
            commentstring: "// %s", // overridden by executor via .with_commentstring()
            format_options: None,
            custom_operators: None,
            viewport: None,
            origin: OperatorOrigin::Motion,
            motion_target: cursor,
            tabstop: 8,
            expandtab: true,
            sticky_column: None,
            tree: None,
            end_adjusted: false,
            force_applied: false,
            line_ends: None,
            starts_in_fold: false,
            virtualedit_block: false,
        }
    }

    /// Builder method: mark the range end as adjusted (exclusive-to-linewise).
    #[inline]
    #[must_use]
    pub const fn with_end_adjusted(mut self, adjusted: bool) -> Self {
        self.end_adjusted = adjusted;
        self
    }

    /// Builder method: record whether a motion force override was applied.
    #[inline]
    #[must_use]
    pub const fn with_force_applied(mut self, applied: bool) -> Self {
        self.force_applied = applied;
        self
    }

    /// Builder method: set what a linewise range holds beyond its text.
    #[inline]
    #[must_use]
    pub const fn with_line_ends(mut self, ends: Option<LineEnds>) -> Self {
        self.line_ends = ends;
        self
    }

    /// Builder method: set [`starts_in_fold`](Self::starts_in_fold).
    #[inline]
    #[must_use]
    pub const fn with_starts_in_fold(mut self, starts: bool) -> Self {
        self.starts_in_fold = starts;
        self
    }

    /// The ends of a linewise range, read from the text when not given.
    pub(crate) fn line_ends(&self) -> LineEnds {
        self.line_ends.unwrap_or_else(|| LineEnds {
            leading_break: has_leading_separator(self.text, self.range),
            last_line: false,
        })
    }

    /// Builder method: enable virtualedit=block padding.
    #[inline]
    #[must_use]
    pub const fn with_virtualedit_block(mut self, enabled: bool) -> Self {
        self.virtualedit_block = enabled;
        self
    }

    /// Builder method: mark this context as derived from a text object.
    #[inline]
    #[must_use]
    pub const fn with_textobject_flag(mut self) -> Self {
        self.origin = OperatorOrigin::TextObject;
        self
    }

    /// Builder method: force numbered register for search/jump motions.
    #[inline]
    #[must_use]
    pub const fn with_force_numbered(mut self) -> Self {
        self.force_numbered_register = true;
        self
    }

    /// Builder method: set shiftwidth for indent operators.
    #[inline]
    #[must_use]
    pub const fn with_shiftwidth(mut self, sw: usize) -> Self {
        self.shiftwidth = sw;
        self
    }

    /// Builder method: set tabstop for indent operators.
    #[inline]
    #[must_use]
    pub const fn with_tabstop(mut self, ts: usize) -> Self {
        self.tabstop = ts;
        self
    }

    /// Builder method: set expandtab for indent operators.
    #[inline]
    #[must_use]
    pub const fn with_expandtab(mut self, et: bool) -> Self {
        self.expandtab = et;
        self
    }

    /// Builder method: set the textwidth the format operators use when no
    /// format options are set (see [`Self::with_format_options`]).
    #[inline]
    #[must_use]
    pub const fn with_textwidth(mut self, tw: usize) -> Self {
        self.textwidth = tw;
        self
    }

    /// Builder method: set the options the format operators read.
    #[inline]
    #[must_use]
    pub const fn with_format_options(
        mut self,
        options: &'text crate::primitives::VimOptions,
    ) -> Self {
        self.format_options = Some(options);
        self
    }

    /// Builder method: set commentstring for commentary operator.
    #[inline]
    #[must_use]
    pub const fn with_commentstring(mut self, cs: &'text str) -> Self {
        self.commentstring = cs;
        self
    }

    /// Builder method: set custom operator provider.
    #[inline]
    #[must_use]
    pub fn with_custom_operators(mut self, provider: &'text dyn CustomOperatorProvider) -> Self {
        self.custom_operators = Some(provider);
        self
    }

    /// Set VimText tree for O(log n) summary queries.
    #[must_use]
    pub const fn with_tree(mut self, tree: &'text vim_text::VimText) -> Self {
        self.tree = Some(tree);
        self
    }

    /// Extract the text within the range.
    /// Adjusts to char boundaries for multibyte safety.
    #[inline]
    #[must_use]
    pub fn range_text(&self) -> &str {
        let clamped = self.range.clamp_end(Offset::new(self.text.len()));
        let (start, end) =
            adjust_to_char_boundaries(self.text, clamped.start().get(), clamped.end().get());
        if start > end {
            return "";
        }
        &self.text[start..end]
    }

    /// Check if the range is empty.
    #[inline]
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.range.is_empty()
    }

    /// Check if operating on whole lines.
    #[inline]
    #[must_use]
    pub const fn is_linewise(&self) -> bool {
        self.motion_type.is_line_wise()
    }

    /// Check if range spans multiple lines.
    #[must_use]
    pub fn spans_multiple_lines(&self) -> bool {
        self.range_text().contains('\n')
    }

    /// Count lines in range.
    ///
    /// Treats a trailing `\n` as a line terminator (not a separator), matching
    /// Vim's linewise semantics where `"hello\n"` is 1 line, not 2.
    #[must_use]
    pub fn line_count(&self) -> usize {
        let text = self.range_text();
        if text.is_empty() {
            return 0;
        }
        let newlines = text.chars().filter(|&c| c == '\n').count();
        if text.ends_with('\n') {
            newlines // trailing \n is a terminator
        } else {
            newlines + 1 // no trailing \n means last line has no terminator
        }
    }
}

// ============================================================================
// Helper Functions (no traits needed!)
// ============================================================================

/// Adjust `start` and `end` to valid UTF-8 char boundaries within `text`.
///
/// `start` is nudged forward, `end` is nudged backward. Returns `(start, end)`.
#[inline]
pub(super) fn adjust_to_char_boundaries(text: &str, start: usize, end: usize) -> (usize, usize) {
    let mut s = start.min(text.len());
    while s < text.len() && !text.is_char_boundary(s) {
        s += 1;
    }
    let mut e = end;
    while e > s && !text.is_char_boundary(e) {
        e -= 1;
    }
    (s, e)
}

/// Compute the cursor position after a deletion.
///
/// - For linewise: first non-blank of the line that will be at the deletion start
///   (or previous line if deleting at end of document). `ends` is what the
///   deleted lines hold there.
/// - For charwise: start of deleted range, clamped to line end
#[inline]
#[must_use]
pub fn cursor_after_delete(
    text: &str,
    range: Range,
    motion_type: MotionType,
    cursor: Offset,
    ends: LineEnds,
) -> Offset {
    use crate::primitives::text_util::{prev_char_boundary, snap_to_char_boundary};
    let raw_start = range.start().get();
    let raw_end = range.clamp_end(Offset::new(text.len())).end().get();

    // Adjust to valid char boundaries for multibyte safety
    let (start, end) = adjust_to_char_boundaries(text, raw_start, raw_end);

    let deleted_len = end.saturating_sub(start);
    let new_doc_len = text.len().saturating_sub(deleted_len);

    if motion_type.is_line_wise() {
        // After linewise delete, cursor goes to start of the line that remains
        // at the deletion point. If we're deleting at end of document (last line),
        // cursor goes to start of the previous line.

        if start >= new_doc_len {
            // Deleting at/past end - cursor goes to the last surviving line,
            // preserving the pre-deletion cursor column (Neovim nosol behavior).
            if new_doc_len == 0 {
                return Offset::ZERO;
            }
            // The line break left at the end ends the last line, unless the
            // empty line after it was deleted or the operator given there.
            let mut remaining = &text[..new_doc_len];
            if !ends.leading_break && cursor.get() < text.len() {
                remaining = remaining.strip_suffix('\n').unwrap_or(remaining);
            }
            let last_line_start = remaining.rfind('\n').map_or(0, |nl| nl + 1);
            // Preserve cursor column (matching Neovim's coladvance(old_col))
            let cursor_pos = cursor.get();
            let cursor_line_start = text[..cursor_pos.min(text.len())]
                .rfind('\n')
                .map_or(0, |p| p + 1);
            let old_col = cursor_pos.saturating_sub(cursor_line_start);
            let last_line_text = &remaining[last_line_start..];
            let last_line_len = last_line_text.find('\n').unwrap_or(last_line_text.len());
            if last_line_len == 0 {
                Offset::new(last_line_start)
            } else {
                let last = prev_char_boundary(last_line_text, last_line_len);
                let clamped_col = snap_to_char_boundary(last_line_text, old_col.min(last));
                Offset::new(last_line_start + clamped_col)
            }
        } else {
            // Normal case: cursor goes to start of the line at 'start',
            // with the pre-deletion cursor column clamped to the surviving
            // line's length.
            //
            // Neovim's nosol (default): clamp pre-deletion curswant to
            // the surviving line's length. This is a two-step process in Neovim:
            // 1. beginline(BL_WHITE | BL_FIX) -> first non-blank
            // 2. do_pending_operator overrides with coladvance(old_curswant)
            // Since nosol is default, step 2 always runs, making the final
            // position = min(old_cursor_col, last_col_of_surviving_line).

            // The surviving content at position `start` after deletion is the
            // original text from `end` onwards.
            let after_delete_offset = end.min(text.len());
            let surviving_content = &text[after_delete_offset..];
            let surviving_line_len = surviving_content
                .find('\n')
                .unwrap_or(surviving_content.len());

            if surviving_line_len == 0 {
                // Empty surviving line — col 0
                Offset::new(start)
            } else {
                // Compute the pre-deletion cursor column
                let cursor_pos = cursor.get();
                let cursor_line_start = text[..cursor_pos.min(text.len())]
                    .rfind('\n')
                    .map_or(0, |p| p + 1);
                let old_col = cursor_pos.saturating_sub(cursor_line_start);

                // Clamp old column to surviving line length
                let last = prev_char_boundary(surviving_content, surviving_line_len);
                let new_col = snap_to_char_boundary(surviving_content, old_col.min(last));
                Offset::new(start + new_col)
            }
        }
    } else {
        // After charwise delete, cursor goes to start of deleted range.
        // Clamp to new document length — offset == new_doc_len is valid
        // when the remaining text ends with '\n' (cursor on the empty last line).
        // For non-newline-terminated text, clamp to last char position.
        let post_delete_text_before = &text[..start];
        let post_delete_text_after = &text[end..];

        // Reconstruct what the new text looks like after deletion
        // If text after deletion point is empty and text before ends with '\n',
        // cursor at start is valid (empty line after newline)
        let max_pos = if post_delete_text_after.is_empty()
            && !post_delete_text_before.is_empty()
            && !post_delete_text_before.ends_with('\n')
        {
            // Text doesn't end with newline, cursor on last char.
            // Use prev_char_boundary for multi-byte safety (the last
            // remaining char may be >1 byte).
            crate::primitives::text_util::prev_char_boundary(
                post_delete_text_before,
                post_delete_text_before.len(),
            )
        } else {
            // Text ends with newline or there's content after deletion point
            new_doc_len
        };

        let mut cursor_pos = start.min(max_pos);

        // Vim normal-mode EOL clamp: if the character at the cursor position
        // after deletion would be '\n', back up to the last character on the
        // line (unless we're on an empty line where the line starts at cursor_pos).
        // After deleting [start, end), the char at position `start` in the new
        // text is `text[end]` in the original text.
        if cursor_pos > 0
            && text.as_bytes().get(end) == Some(&b'\n')
            && (start == 0 || text.as_bytes().get(start - 1) != Some(&b'\n'))
        {
            cursor_pos = crate::primitives::text_util::prev_char_boundary(&text[..start], start);
        }

        Offset::new(cursor_pos)
    }
}

/// Extract text from a range, handling bounds.
/// Adjusts offsets to valid char boundaries for multibyte safety.
#[inline]
#[must_use]
pub fn extract_range_text(text: &str, range: Range) -> VimString {
    let clamped = range.clamp_end(Offset::new(text.len()));
    let (start, end) = adjust_to_char_boundaries(text, clamped.start().get(), clamped.end().get());
    if start > end {
        return VimString::new("");
    }
    VimString::new(&text[start..end])
}

/// What a linewise range at the end of the text holds. The text cannot tell:
/// in `"a\n\n"` the last two bytes are the empty line and its break, or the
/// break before the last line and that line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineEnds {
    /// The range starts with the break of the line before its lines.
    pub leading_break: bool,
    /// The last line of the text is in the range. After a final line break
    /// that is an empty line.
    pub last_line: bool,
}

impl LineEnds {
    /// Lines that end with their own line break.
    pub(crate) const WITHIN: Self = Self {
        leading_break: false,
        last_line: false,
    };
}

/// Where the lines of an operator given at `caret` end, for a range that goes
/// to `to`. The empty line after a final line break is the end of the file,
/// not a line, unless the operator was given there.
pub(crate) fn last_in_file(text: &str, caret: usize, to: usize) -> usize {
    if caret < text.len() && to >= text.len() && text.ends_with('\n') {
        text.len() - 1
    } else {
        to
    }
}

/// The lines from that of `from` to that of `to`. A delete that leaves no
/// line below them takes the break before them instead.
pub(crate) fn whole_lines(
    text: &str,
    from: usize,
    to: usize,
    operator: crate::grammar::types::Operator,
) -> (Range, LineEnds) {
    use crate::commands::helpers::{line_end_for_offset, line_start_for_offset};
    let (from, to) = (from.min(text.len()), to.min(text.len()));
    let start = line_start_for_offset(text, from);
    let end = line_end_for_offset(text, to);
    let last_line = end == text.len();
    let leading_break =
        last_line && start > 0 && operator == crate::grammar::types::Operator::Delete;
    (
        Range::from_raw(
            start - usize::from(leading_break),
            end + usize::from(!last_line),
        ),
        LineEnds {
            leading_break,
            last_line,
        },
    )
}

/// Whether a linewise `range` starts with the line break that ends the line
/// before it, taken in to delete the last line, rather than with an empty
/// line.
pub(crate) fn has_leading_separator(text: &str, range: Range) -> bool {
    let (start, end) = (range.start().get(), range.end().get());
    let bytes = text.as_bytes();
    start > 0
        && start < end
        && bytes.get(start) == Some(&b'\n')
        && (bytes.get(start - 1) != Some(&b'\n') || (end >= text.len() && !text.ends_with('\n')))
}

/// Normalize extracted text for linewise register storage.
///
/// Handles the EOF edge case: when an operator range extends backward
/// to include the preceding newline (line separator), that leading `\n`
/// must be stripped — it's a connector between lines, not content.
///
/// For blank lines, the leading `\n` IS content and must be preserved.
/// Detection: if the byte before the range start is a non-newline char,
/// the leading `\n` is a separator. If it's `\n` (or range starts at 0),
/// it's blank-line content.
///
/// # Invariant
///
/// Output always ends with `\n` and is never empty (at minimum `"\n"`).
///
/// Returns `Cow::Borrowed` when no transformation is needed (content has no
/// leading separator and already ends with `\n`), avoiding allocation.
#[must_use]
pub fn normalize_linewise_register<'a>(
    extracted: &'a str,
    full_text: &str,
    range: Range,
) -> std::borrow::Cow<'a, str> {
    let ends = LineEnds {
        leading_break: has_leading_separator(full_text, range),
        last_line: false,
    };
    linewise_register(extracted, ends)
}

/// The lines of `extracted`, each with its line break.
pub(crate) fn linewise_register(extracted: &str, ends: LineEnds) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    let lines = if ends.leading_break {
        extracted.strip_prefix('\n').unwrap_or(extracted)
    } else {
        extracted
    };
    if ends.last_line || !lines.ends_with('\n') {
        Cow::Owned(format!("{lines}\n"))
    } else {
        Cow::Borrowed(lines)
    }
}

/// Check if range spans a full line (or multiple lines).
#[must_use]
pub fn is_full_line_delete(text: &str, range: Range) -> bool {
    if range.is_empty() || text.is_empty() {
        return false;
    }

    let start = range.start().get();
    let end = range.clamp_end(Offset::new(text.len())).end().get();

    // Check if start is at line beginning
    let at_line_start = start == 0 || text.as_bytes().get(start.saturating_sub(1)) == Some(&b'\n');

    // Check if end is at line end (or document end)
    let at_line_end =
        end >= text.len() || text.as_bytes().get(end.saturating_sub(1)) == Some(&b'\n');

    at_line_start && at_line_end
}

/// Origin of the operator's range — how the range was derived.
///
/// Replaces the impossible `(from_textobject: bool, from_visual: bool)` pair.
/// Only one origin can be active at a time; a motion-derived range is neither
/// a text object nor a visual selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OperatorOrigin {
    /// Range derived from a motion (e.g., `dw`, `y3j`, `c$`).
    Motion,
    /// Range derived from a text object (e.g., `diw`, `ci(`, `yap`).
    TextObject,
    /// Range derived from a visual selection (e.g., `Vd`, `viy`).
    Visual,
}

/// Motion inclusivity for operator range calculation.
///
/// Case transformation direction.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum CaseTransform {
    /// Convert to lowercase.
    Lower,
    /// Convert to uppercase.
    Upper,
    /// Toggle case.
    Toggle,
    /// ROT13 cipher.
    Rot13,
    /// ROT47 cipher.
    Rot47,
}

/// Indentation shift direction.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum ShiftDirection {
    /// Shift left (outdent).
    Left,
    /// Shift right (indent).
    Right,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::CommandResult;

    #[test]
    fn test_operator_context_range_text() {
        let ctx = OperatorContext::new(
            "hello world",
            Range::from_raw(0, 5),
            MotionType::CharWise,
            None,
            1,
            Offset::new(0),
        );
        assert_eq!(ctx.range_text(), "hello");
    }

    #[test]
    fn test_operator_context_line_count() {
        let ctx = OperatorContext::new(
            "line1\nline2\nline3",
            Range::from_raw(0, 11),
            MotionType::LineWise,
            None,
            1,
            Offset::new(0),
        );
        assert_eq!(ctx.line_count(), 2); // "line1\nline2" has 2 lines
    }

    #[test]
    fn test_cursor_after_delete_charwise() {
        let text = "hello world";
        let range = Range::from_raw(0, 5);
        let cursor = cursor_after_delete(
            text,
            range,
            MotionType::CharWise,
            Offset::new(0),
            LineEnds::WITHIN,
        );
        assert_eq!(cursor.get(), 0);
    }

    #[test]
    fn test_is_full_line_delete() {
        assert!(is_full_line_delete("hello\n", Range::from_raw(0, 6)));
        assert!(!is_full_line_delete("hello world", Range::from_raw(0, 5)));
    }

    #[test]
    fn test_operator_result_must_use() {
        // This tests that creating a result doesn't panic
        let result = CommandResult::empty(Offset::new(0));
        assert!(result.is_empty());
    }

    #[test]
    fn end_adjusted_default_false() {
        let ctx = OperatorContext::new(
            "hello",
            Range::from_raw(0, 5),
            MotionType::CharWise,
            None,
            1,
            Offset::new(0),
        );
        assert!(!ctx.end_adjusted);
    }

    #[test]
    fn end_adjusted_builder() {
        let ctx = OperatorContext::new(
            "hello",
            Range::from_raw(0, 5),
            MotionType::CharWise,
            None,
            1,
            Offset::new(0),
        )
        .with_end_adjusted(true);
        assert!(ctx.end_adjusted);
    }
}

/// Context for visual operator selection dispatch.
///
/// Contains pre-resolved parameters — execution layer resolves these
/// from `ExecutionContext`, then passes them here. This keeps the dispatch
/// layer independent of execution types.
pub struct SelectionOperatorContext<'text> {
    /// Document text.
    pub text: &'text str,
    /// Pre-resolved operator range (from live selection or LastVisualInfo).
    pub range: Range,
    /// Motion type (CharWise or LineWise).
    pub motion_type: MotionType,
    /// Target register.
    pub register: Option<RegisterName>,
    /// Final cursor position (computed from selection resolution).
    pub cursor_pos: Offset,
    /// The operator being applied.
    pub operator: crate::grammar::types::Operator,
    /// Visual exit info — Some if we're in live visual mode and need exit effects.
    /// Contains (visual_type, selection) for computing LastVisualInfo + marks.
    pub visual_exit: Option<(
        crate::primitives::VisualType,
        crate::primitives::SelectionRange,
    )>,
    /// Comment string for commentary operator (from VimOptions).
    pub commentstring: &'text str,
    /// Custom operator provider for `Operator::Custom(id)`.
    pub custom_operators: Option<&'text dyn CustomOperatorProvider>,
    /// Viewport info for H/M/L motions within operator contexts.
    pub viewport: Option<crate::commands::motions::types::ViewportInfo>,
    /// Shiftwidth for indent operators.
    pub shiftwidth: usize,
    /// Tab stop width for virtual column computation in `LastVisualInfo`.
    pub tabstop: usize,
    /// Whether to use spaces instead of tabs for indentation.
    pub expandtab: bool,
    /// Engine options, for the format operators.
    pub options: &'text crate::primitives::VimOptions,
    /// Sticky column (curswant) for nosol cursor placement after linewise delete.
    pub sticky_column: Option<crate::primitives::VirtualColumn>,
    /// What a linewise range holds. `None` when only the text can tell.
    pub line_ends: Option<LineEnds>,
}

/// Input context for operator+motion dispatch.
///
/// Bundles the full context needed for `dispatch_operator_with_motion`,
/// avoiding a long positional argument list.
pub struct OperatorMotionInput<'text> {
    /// The operator to apply (e.g., `Delete`, `Yank`, `Change`).
    pub operator: Operator,
    /// The motion that defines the range (e.g., `WordForward`, `Down`).
    pub motion: Motion,
    /// Repeat count (product of count1 and count2, always >= 1).
    pub count: u32,
    /// Target register, if explicitly specified.
    pub register: Option<RegisterName>,
    /// Full document text.
    pub text: &'text str,
    /// Current cursor byte offset.
    pub cursor: Offset,
    /// Active search pattern and direction, for search-based motions.
    pub search: Option<(&'text str, crate::primitives::Direction)>,
    /// Last `f`/`t`/`F`/`T` find, for `;` and `,` repeat.
    pub last_find: Option<crate::primitives::LastFind>,
    /// Shiftwidth for indent operators (from VimOptions).
    pub shiftwidth: usize,
    /// Textwidth from VimOptions. The format operators read `options`
    /// instead, so this matters only to a context built without them.
    pub textwidth: usize,
    /// Engine options (for motion dispatch).
    pub options: &'text crate::primitives::VimOptions,
    /// Motion force override (`dv$` = charwise, `dVj` = linewise, `d<C-v>j` = blockwise).
    pub force_type: Option<MotionType>,
    /// Custom operator provider for `Operator::Custom(id)`.
    pub custom_operators: Option<&'text dyn CustomOperatorProvider>,
    /// Viewport info for H/M/L motions within operator contexts.
    pub viewport: Option<crate::commands::motions::types::ViewportInfo>,
    /// Sticky column (curswant) for vertical motions (j/k/G/gg).
    /// Propagated from the engine state so operator-internal motions
    /// like the `gg` in `gUgg` honor `$`-set MAXCOL.
    pub sticky_column: Option<crate::primitives::VirtualColumn>,
    /// Fold provider for fold-aware range expansion.
    /// When present, operator ranges touching a closed fold are expanded
    /// to include the entire fold.
    pub fold_provider: Option<&'text dyn crate::document::FoldProvider>,
}
