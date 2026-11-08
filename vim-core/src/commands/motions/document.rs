//! Document motions: gg, G, %, H, M, L
//!
//! Motions that move to specific locations in the document or screen.
//!
//! # Philosophy
//!
//! Plain functions, not trait methods. Each motion is a standalone
//! function called directly from dispatch.

use super::types::{MotionContext, MotionResult, ViewportInfo};
use crate::commands::helpers::{
    first_non_blank_in_line, line_content, line_count, line_of, line_start,
};
use crate::document::FoldProvider;
use crate::primitives::{Direction, LineNumber, Offset};

// ─────────────────────────────────────────────────────────────────────────────
// Document Motions
// ─────────────────────────────────────────────────────────────────────────────

/// `gg` - Go to first line (or Nth line with count).
///
/// Preserves cursor column (curswant), matching Neovim behavior.
/// When the target line is the same as the current line, cursor stays put.
pub fn gg(ctx: &MotionContext<'_>) -> MotionResult {
    let total_lines = line_count(ctx.text);
    if total_lines == 0 {
        return MotionResult::Position(Offset::new(0));
    }

    // gg with count goes to line N (1-indexed)
    let target_line = (ctx.count_usize()).saturating_sub(1).min(total_lines - 1);
    let current_line = line_of(ctx.text, ctx.cursor.get());

    if target_line == current_line {
        return MotionResult::Position(ctx.cursor);
    }

    super::line::position_at_column(ctx, target_line)
}

/// `G` - Go to last line (or Nth line with count).
///
/// Preserves cursor column (curswant), matching Neovim behavior.
/// When the target line is the same as the current line, cursor stays put.
#[allow(non_snake_case, reason = "Vim motion name")]
pub fn G(ctx: &MotionContext<'_>) -> MotionResult {
    let total_lines = line_count(ctx.text);
    if total_lines == 0 {
        return MotionResult::Position(Offset::new(0));
    }

    // G without count = last line, with explicit count = line N (1-indexed)
    let target_line = if ctx.explicit_count {
        // Explicit count: go to line N
        (ctx.count_usize()).saturating_sub(1).min(total_lines - 1)
    } else {
        // No count: go to last line
        total_lines - 1
    };

    let current_line = line_of(ctx.text, ctx.cursor.get());
    if target_line == current_line {
        return MotionResult::Position(ctx.cursor);
    }

    super::line::position_at_column(ctx, target_line)
}

/// `%` with count - Go to percentage of file.
pub fn percent(ctx: &MotionContext<'_>) -> MotionResult {
    let total_lines = line_count(ctx.text);
    if total_lines == 0 {
        return MotionResult::Position(Offset::new(0));
    }

    let percent = ctx.count.min(100) as usize;
    // Vim formula: (total_lines * percent + 99) / 100 gives 1-indexed line
    let target_line_1indexed = (total_lines * percent).div_ceil(100);
    let target_line = target_line_1indexed.saturating_sub(1).min(total_lines - 1);
    goto_line_first_non_blank(ctx.text, target_line)
}

/// `H` - Top of visible screen.
///
/// With `nostartofline` (Neovim default), preserves cursor column.
/// With a closed fold in the window the fold counts as one line and the
/// count stops at the bottom line (Vim `normal.c` `nv_scroll`).
#[allow(non_snake_case, reason = "Vim motion name")]
pub fn H(ctx: &MotionContext<'_>) -> MotionResult {
    let Some(viewport) = ctx.viewport else {
        return MotionResult::NeedsViewport;
    };
    let Some(screen) = Screen::new(ctx) else {
        return MotionResult::Position(Offset::new(0));
    };
    let top = screen.top(viewport);
    let bottom = screen.bottom(viewport);
    let target = if screen.folds_between(top, bottom) {
        let mut line = top;
        for _ in 1..ctx.count_usize() {
            match screen.down(line) {
                Some(next) if line < bottom => line = next,
                _ => break,
            }
        }
        line
    } else {
        (top + ctx.count_usize().saturating_sub(1)).min(screen.last)
    };
    goto_line_preserve_column(ctx.text, target, ctx.cursor.get())
}

/// `M` - Middle of visible screen.
///
/// With `nostartofline` (Neovim default), preserves cursor column. The line
/// that holds the middle row of the rows the text fills (Vim `normal.c`
/// `nv_scroll`).
#[allow(non_snake_case, reason = "Vim motion name")]
pub fn M(ctx: &MotionContext<'_>) -> MotionResult {
    let Some(viewport) = ctx.viewport else {
        return MotionResult::NeedsViewport;
    };
    let Some(screen) = Screen::new(ctx) else {
        return MotionResult::Position(Offset::new(0));
    };
    let top = screen.top(viewport);
    let bottom = screen.bottom(viewport);
    let height = viewport.height.max(1);
    let filled = if screen.down(bottom).is_none() {
        screen.rows_between(top, bottom).min(height)
    } else {
        height
    };
    let half = filled.div_ceil(2).max(1);
    let mut line = top;
    let mut used = 0;
    loop {
        used += screen.rows(line);
        if used >= half {
            break;
        }
        match screen.down(line) {
            Some(next) => line = next,
            None => break,
        }
    }
    if line != top && used > height {
        line = screen.up(line).unwrap_or(top);
    }
    goto_line_preserve_column(ctx.text, line, ctx.cursor.get())
}

/// `L` - Bottom of visible screen.
///
/// With `nostartofline` (Neovim default), preserves cursor column.
/// With a closed fold in the window the fold counts as one line and the
/// count stops at the top line (Vim `normal.c` `nv_scroll`).
#[allow(non_snake_case, reason = "Vim motion name")]
pub fn L(ctx: &MotionContext<'_>) -> MotionResult {
    let Some(viewport) = ctx.viewport else {
        return MotionResult::NeedsViewport;
    };
    let Some(screen) = Screen::new(ctx) else {
        return MotionResult::Position(Offset::new(0));
    };
    let top = screen.top(viewport);
    let bottom = screen.bottom(viewport);
    let back = ctx.count_usize().saturating_sub(1);
    let target = if back > bottom {
        0
    } else if screen.folds_between(top, bottom) {
        let mut line = bottom;
        for _ in 0..back {
            match screen.up(line) {
                Some(prev) if line > top => line = prev,
                _ => break,
            }
        }
        line
    } else {
        bottom.saturating_sub(back)
    };
    goto_line_preserve_column(ctx.text, target, ctx.cursor.get())
}

/// The line `H`, `M` or `L` put the cursor on, moved inside `'scrolloff'`
/// rows of the window's edges where the buffer goes on past them (Vim
/// `move.c` `cursor_correct`). The column is kept as `goto_line` would.
#[must_use]
pub fn keep_scrolloff(ctx: &MotionContext<'_>, target: Offset) -> Offset {
    let Some(viewport) = ctx.viewport else {
        return target;
    };
    let Some(screen) = Screen::new(ctx) else {
        return target;
    };
    let so = ctx.options.scrolloff();
    let top = screen.top(viewport);
    let bottom = screen.bottom(viewport);
    let at_start = screen.up(top).is_none();
    let at_end = screen.down(bottom).is_none();
    let height = viewport.height.max(1);
    let (mut above_wanted, mut below_wanted) = (so, so);
    if at_start {
        above_wanted = 0;
        below_wanted = below_wanted.min(height / 2);
    }
    if at_end {
        below_wanted = 0;
        above_wanted = above_wanted.min((height - 1) / 2);
    }
    let cln = line_of(ctx.text, target.get());

    let (mut first, mut last) = (top, bottom);
    let (mut above, mut below) = (0, 0);
    while (above < above_wanted || below < below_wanted) && first < last {
        if below < below_wanted && (below <= above || above >= above_wanted) {
            below += screen.rows(last);
            match screen.up(last) {
                Some(prev) => last = prev,
                None => break,
            }
        }
        if above < above_wanted && (above < below || below >= below_wanted) {
            above += screen.rows(first);
            match screen.down(first) {
                Some(next) => first = next,
                None => break,
            }
        }
    }
    let line = if first == last {
        first
    } else if first > last {
        last
    } else if cln < first && !at_start {
        first
    } else if cln > last && !at_end {
        last
    } else {
        cln
    };
    if line == cln {
        return target;
    }
    match goto_line_preserve_column(ctx.text, line, ctx.cursor.get()) {
        MotionResult::Position(offset) => offset,
        _ => target,
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Scroll Motions
// ─────────────────────────────────────────────────────────────────────────────

/// `Ctrl-D` - Scroll half page down.
///
/// Moves cursor down by half the window height (or count lines if specified).
/// Cursor goes to first non-blank of the target line. A closed fold counts
/// as one line.
pub fn ctrl_d(ctx: &MotionContext<'_>) -> MotionResult {
    let Some(viewport) = ctx.viewport else {
        return MotionResult::NeedsViewport;
    };
    let Some(screen) = Screen::new(ctx) else {
        return MotionResult::Position(Offset::new(0));
    };
    let current = line_of(ctx.text, ctx.cursor.get());
    let scroll_amount = scroll_half_amount(ctx, viewport.height);
    goto_line_first_non_blank(ctx.text, screen.walk_down(current, scroll_amount))
}

/// `Ctrl-U` - Scroll half page up.
pub fn ctrl_u(ctx: &MotionContext<'_>) -> MotionResult {
    let Some(viewport) = ctx.viewport else {
        return MotionResult::NeedsViewport;
    };
    let Some(screen) = Screen::new(ctx) else {
        return MotionResult::Position(Offset::new(0));
    };
    let current = line_of(ctx.text, ctx.cursor.get());
    let scroll_amount = scroll_half_amount(ctx, viewport.height);
    goto_line_first_non_blank(ctx.text, screen.walk_up(current, scroll_amount))
}

/// Compute scroll amount for half-page scrolls.
///
/// Priority: explicit count > sticky count > half viewport height.
pub(crate) const fn scroll_half_amount(ctx: &MotionContext<'_>, viewport_height: usize) -> usize {
    if ctx.explicit_count {
        ctx.count_usize()
    } else if let Some(sticky) = ctx.scroll_half_count {
        sticky as usize
    } else {
        viewport_height / 2
    }
}

/// Lines a full-page scroll moves: the height less two lines of overlap,
/// at least one.
#[must_use]
pub(crate) const fn page_amount(viewport_height: usize) -> usize {
    let page = viewport_height.saturating_sub(2);
    if page == 0 {
        1
    } else {
        page
    }
}

/// `Ctrl-F` - Scroll full page forward.
pub fn ctrl_f(ctx: &MotionContext<'_>) -> MotionResult {
    let Some(viewport) = ctx.viewport else {
        return MotionResult::NeedsViewport;
    };
    let Some(screen) = Screen::new(ctx) else {
        return MotionResult::Position(Offset::new(0));
    };
    let current = line_of(ctx.text, ctx.cursor.get());
    let scroll_amount = page_amount(viewport.height).saturating_mul(ctx.count_usize());
    goto_line_first_non_blank(ctx.text, screen.walk_down(current, scroll_amount))
}

/// `Ctrl-B` - Scroll full page backward.
pub fn ctrl_b(ctx: &MotionContext<'_>) -> MotionResult {
    let Some(viewport) = ctx.viewport else {
        return MotionResult::NeedsViewport;
    };
    let Some(screen) = Screen::new(ctx) else {
        return MotionResult::Position(Offset::new(0));
    };
    // If viewport is already at top, cursor doesn't move
    if screen.up(screen.top(viewport)).is_none() {
        return MotionResult::Position(ctx.cursor);
    }
    let current = line_of(ctx.text, ctx.cursor.get());
    let scroll_amount = page_amount(viewport.height).saturating_mul(ctx.count_usize());
    goto_line_first_non_blank(ctx.text, screen.walk_up(current, scroll_amount))
}

/// `Ctrl-E` - Scroll viewport down one line.
///
/// Unlike Ctrl-D, this scrolls the viewport without necessarily moving the cursor.
/// However, if the cursor would go above the visible area, it moves down to stay visible.
/// A closed fold scrolls as one line (Vim `move.c` `scrollup`).
pub fn ctrl_e(ctx: &MotionContext<'_>) -> MotionResult {
    let Some(viewport) = ctx.viewport else {
        return MotionResult::NeedsViewport;
    };
    let Some(screen) = Screen::new(ctx) else {
        return MotionResult::Position(Offset::new(0));
    };
    let current = line_of(ctx.text, ctx.cursor.get());
    let new_topline = screen.walk_down(screen.top(viewport), ctx.count_usize());
    // If cursor is above new topline, move it down
    let target = if current < new_topline {
        new_topline
    } else {
        current
    };
    goto_line_first_non_blank(ctx.text, target)
}

/// `Ctrl-Y` - Scroll viewport up one line.
pub fn ctrl_y(ctx: &MotionContext<'_>) -> MotionResult {
    let Some(viewport) = ctx.viewport else {
        return MotionResult::NeedsViewport;
    };
    let Some(screen) = Screen::new(ctx) else {
        return MotionResult::Position(Offset::new(0));
    };
    let current = line_of(ctx.text, ctx.cursor.get());
    let new_topline = screen.walk_up(screen.top(viewport), ctx.count_usize());
    let new_botline = screen.bottom_from(new_topline, viewport.height);
    // If cursor is below new bottom, move it up
    let target = if current > new_botline {
        new_botline
    } else {
        current
    };
    goto_line_first_non_blank(ctx.text, target)
}

// ─────────────────────────────────────────────────────────────────────────────
// Screen lines
// ─────────────────────────────────────────────────────────────────────────────

/// The lines a window shows, as the viewport motions count them: a line in
/// a closed fold takes no row, any other line `FoldProvider::screen_rows`
/// rows. Without a fold provider every line shows and takes one row.
#[derive(Clone, Copy)]
pub(crate) struct Screen<'a> {
    fold: Option<&'a dyn FoldProvider>,
    /// The last document line.
    pub(crate) last: usize,
}

impl<'a> Screen<'a> {
    /// `None` for an empty document.
    pub(crate) fn new(ctx: &MotionContext<'a>) -> Option<Self> {
        let total = line_count(ctx.text);
        (total > 0).then(|| Self {
            fold: ctx.providers.fold,
            last: total - 1,
        })
    }

    fn hidden(&self, line: usize) -> bool {
        self.fold
            .is_some_and(|fold| fold.is_folded(LineNumber::new(line)))
    }

    /// Rows a shown line takes.
    pub(crate) fn rows(&self, line: usize) -> usize {
        self.fold
            .map_or(1, |fold| fold.screen_rows(LineNumber::new(line)).max(1))
    }

    /// The next shown line after `line`.
    pub(crate) fn down(&self, line: usize) -> Option<usize> {
        let next = line + 1;
        if next > self.last {
            return None;
        }
        let next = match self.fold {
            Some(fold) if fold.is_folded(LineNumber::new(next)) => fold
                .next_visible_line(LineNumber::new(next), Direction::Forward)
                .get(),
            _ => next,
        };
        (next <= self.last && !self.hidden(next)).then_some(next)
    }

    /// The shown line before `line`.
    pub(crate) fn up(&self, line: usize) -> Option<usize> {
        let prev = line.checked_sub(1)?.min(self.last);
        let prev = match self.fold {
            Some(fold) if fold.is_folded(LineNumber::new(prev)) => fold
                .next_visible_line(LineNumber::new(prev), Direction::Backward)
                .get(),
            _ => prev,
        };
        (!self.hidden(prev)).then_some(prev)
    }

    /// `n` shown lines down from `line`, or the last shown line.
    pub(crate) fn walk_down(&self, mut line: usize, n: usize) -> usize {
        for _ in 0..n {
            match self.down(line) {
                Some(next) => line = next,
                None => break,
            }
        }
        line
    }

    /// `n` shown lines up from `line`, or the first shown line.
    pub(crate) fn walk_up(&self, mut line: usize, n: usize) -> usize {
        for _ in 0..n {
            match self.up(line) {
                Some(prev) => line = prev,
                None => break,
            }
        }
        line
    }

    /// `line` if it shows, else the line that shows its fold (the header),
    /// else the first shown line after it.
    fn shown(&self, line: usize) -> usize {
        let line = line.min(self.last);
        if !self.hidden(line) {
            return line;
        }
        self.up(line + 1)
            .filter(|&l| l <= line)
            .or_else(|| self.down(line))
            .unwrap_or(line)
    }

    /// The window's top line.
    pub(crate) fn top(&self, viewport: ViewportInfo) -> usize {
        self.shown(viewport.first_line)
    }

    /// The last line that fits in the window.
    pub(crate) fn bottom(&self, viewport: ViewportInfo) -> usize {
        let top = self.top(viewport);
        match viewport.last_line {
            Some(last) => self.shown(last).max(top),
            None => self.bottom_from(top, viewport.height),
        }
    }

    /// The last line that fits in `height` rows from `top`.
    pub(crate) fn bottom_from(&self, top: usize, height: usize) -> usize {
        let mut line = top;
        let mut used = self.rows(top);
        while let Some(next) = self.down(line) {
            used += self.rows(next);
            if used > height {
                break;
            }
            line = next;
        }
        line
    }

    /// Rows of the shown lines from `first` to `last`.
    fn rows_between(&self, first: usize, last: usize) -> usize {
        let mut line = first;
        let mut rows = self.rows(first);
        while line < last {
            match self.down(line) {
                Some(next) => {
                    rows += self.rows(next);
                    line = next;
                }
                None => break,
            }
        }
        rows
    }

    /// Whether a closed fold hides a line between `first` and `last`.
    pub(crate) fn folds_between(&self, first: usize, last: usize) -> bool {
        let mut line = first;
        while line < last {
            match self.down(line) {
                Some(next) if next == line + 1 => line = next,
                _ => return true,
            }
        }
        false
    }

    /// Whether the document has more shown lines than `height`.
    pub(crate) fn taller_than(&self, height: usize) -> bool {
        let first = self.shown(0);
        self.walk_down(first, height) != self.walk_down(first, height.saturating_sub(1))
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Helper Functions
// ─────────────────────────────────────────────────────────────────────────────

/// Go to a line and preserve current cursor column (nostartofline behavior).
///
/// Keeps the same byte column as the cursor has in its current line.
/// If the target line is shorter, clamps to the last character.
fn goto_line_preserve_column(text: &str, line: usize, cursor: usize) -> MotionResult {
    let target_start = line_start(text, line).unwrap_or(0);
    let target_content_len = line_content(text, line).map_or(0, str::len);

    // Current column = cursor offset minus start of current line
    let current_line = line_of(text, cursor);
    let current_line_start = line_start(text, current_line).unwrap_or(0);
    let col = cursor - current_line_start;

    // Clamp column to target line length (last char for normal mode)
    let clamped_col = col.min(target_content_len.saturating_sub(1));
    MotionResult::Position(Offset::new(target_start + clamped_col))
}

/// Go to a line and position at first non-blank character.
fn goto_line_first_non_blank(text: &str, line: usize) -> MotionResult {
    let line_start_pos = line_start(text, line).unwrap_or(0);

    if let Some(content) = line_content(text, line) {
        let non_blank = first_non_blank_in_line(content);
        MotionResult::Position(Offset::new(line_start_pos + non_blank))
    } else {
        MotionResult::Position(Offset::new(line_start_pos))
    }
}

/// Insert and Replace `<PageDown>`: the page of Ctrl-F, keeping the
/// curswant as Vim's edit.c `ins_pagedown()` does with 'nostartofline'
/// (move.c `onepage()`).
pub fn insert_page_down(ctx: &MotionContext<'_>) -> MotionResult {
    keep_curswant(ctx, ctrl_f(ctx))
}

/// Insert and Replace `<PageUp>`: the page of Ctrl-B, keeping the curswant
/// (edit.c `ins_pageup()`).
pub fn insert_page_up(ctx: &MotionContext<'_>) -> MotionResult {
    keep_curswant(ctx, ctrl_b(ctx))
}

fn keep_curswant(ctx: &MotionContext<'_>, result: MotionResult) -> MotionResult {
    let MotionResult::Position(pos) = result else {
        return result;
    };
    let line = line_of(ctx.text, pos.get());
    super::line::past_end_when_wanted(ctx, super::line::position_at_column(ctx, line))
}
