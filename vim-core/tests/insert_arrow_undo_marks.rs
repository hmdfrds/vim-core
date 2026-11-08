//! An arrow key in Insert mode ends an undo step like any other.

use vim_test::prelude::*;

/// Undo puts `'[` and `']` at the start of the changed lines (undo.c
/// `u_undoredo()`), for a step an arrow key ended too.
#[test]
fn undo_of_a_step_an_arrow_ended_marks_the_line_start() {
    let mut s = TestSession::new("|ab cd\nef\n");
    s.feed("ii<Down><Esc>u");
    assert_eq!(s.text(), "ab cd\nef\n");
    assert_eq!(s.mark('['), Some(0));
    assert_eq!(s.mark(']'), Some(0));
}
