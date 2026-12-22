//! Caret moves the host makes itself, reported with their cause.

use vim_core::execution::{HostCursorCause, HostSession};
use vim_core::keymap::{Key, KeyEvent, Modifiers};
use vim_core::primitives::{Mode, VisualType};

fn session(text: &str) -> HostSession {
    let mut s = HostSession::new(text);
    s.set_shadow_text(text);
    s
}

fn keys(s: &mut HostSession, keys: &str) {
    for c in keys.chars() {
        s.process_key_host(KeyEvent::char(c));
    }
}

fn key(k: Key) -> HostCursorCause {
    HostCursorCause::Key(KeyEvent::new(k, Modifiers::NONE))
}

/// A Normal-mode caret past the end of a line stays on its last character
/// (Vim's misc2.c `check_cursor_col()`).
#[test]
fn normal_caret_past_the_line_end_is_kept_on_the_last_character() {
    let mut s = session("abc\nde\n");
    let _ = s.apply_host_cursor_host(3, HostCursorCause::Mouse);
    assert_eq!(s.cursor_offset(), 2);
    let _ = s.apply_host_cursor_host(6, HostCursorCause::Mouse);
    assert_eq!(s.cursor_offset(), 5);
}

#[test]
fn a_caret_move_cancels_a_pending_operator() {
    let mut s = session("abc def\n");
    keys(&mut s, "d");
    let _ = s.apply_host_cursor_host(4, HostCursorCause::Mouse);
    keys(&mut s, "w");
    assert_eq!(s.text(), "abc def\n");
    assert_eq!(s.mode(), Mode::Normal);
}

/// A move in Visual mode extends the selection from its anchor and keeps
/// the Visual type, as a motion does (Vim's normal.c `nv_right()` in
/// Visual).
#[test]
fn visual_extends_the_selection() {
    let mut s = session("abcdef\n");
    keys(&mut s, "v");
    let _ = s.apply_host_cursor_host(3, key(Key::Right));
    assert_eq!(s.mode(), Mode::Visual(VisualType::Char));
    keys(&mut s, "d");
    assert_eq!(s.text(), "ef\n");
}

#[test]
fn linewise_visual_stays_linewise() {
    let mut s = session("ab\ncd\nef\n");
    keys(&mut s, "V");
    let _ = s.apply_host_cursor_host(4, HostCursorCause::Mouse);
    assert_eq!(s.mode(), Mode::Visual(VisualType::Line));
    keys(&mut s, "d");
    assert_eq!(s.text(), "ef\n");
}

/// Vertical keys keep curswant, other moves set it to the caret column
/// (Vim's `w_set_curswant`).
#[test]
fn a_vertical_key_keeps_curswant() {
    let mut s = session("abcdef\nab\nabcdef\n");
    keys(&mut s, "4l");
    let _ = s.apply_host_cursor_host(8, key(Key::Down));
    keys(&mut s, "j");
    assert_eq!(s.cursor_offset(), 14);
}

/// `<Right>` at a line end only beeps in Insert (edit.c `ins_right()`), so a
/// host that reports it with the caret unmoved keeps curswant.
#[test]
fn an_arrow_that_moved_nothing_keeps_curswant() {
    let mut s = session("abcdef\nab\nabcdef\n");
    keys(&mut s, "4li");
    let _ = s.apply_host_cursor_host(9, key(Key::Down));
    let _ = s.apply_host_cursor_host(9, key(Key::Right));
    s.process_key_host(KeyEvent::new(Key::Down, Modifiers::NONE));
    assert_eq!(s.cursor_offset(), 14);
    let _ = s.apply_host_cursor_host(9, key(Key::Home));
    s.process_key_host(KeyEvent::new(Key::Down, Modifiers::NONE));
    assert_eq!(s.cursor_offset(), 12);
}

#[test]
fn a_click_sets_curswant() {
    let mut s = session("abcdef\nab\nabcdef\n");
    keys(&mut s, "4l");
    let _ = s.apply_host_cursor_host(8, HostCursorCause::Mouse);
    keys(&mut s, "j");
    assert_eq!(s.cursor_offset(), 11);
}

/// `<End>` sticks curswant to the line end, as `$` (Vim's edit.c
/// `ins_end()`, `w_curswant = MAXCOL`).
#[test]
fn end_sticks_to_the_line_end() {
    let mut s = session("ab\nabcdef\n");
    let _ = s.apply_host_cursor_host(1, key(Key::End));
    keys(&mut s, "j");
    assert_eq!(s.cursor_offset(), 8);
}

/// A caret move in Insert mode breaks the undo sequence, as Vim's arrow
/// keys do (edit.c `start_arrow()`).
#[test]
fn an_insert_caret_move_breaks_undo() {
    let mut s = session("\n");
    keys(&mut s, "ifoo");
    let _ = s.apply_host_cursor_host(0, HostCursorCause::Mouse);
    keys(&mut s, "x");
    s.process_key_host(KeyEvent::new(Key::Escape, Modifiers::NONE));
    assert_eq!(s.text(), "xfoo\n");
    keys(&mut s, "u");
    assert_eq!(s.text(), "foo\n");
    assert_eq!(s.engine().state().last_inserted_text(), "x");
}

/// The caret the engine already has is no move.
#[test]
fn the_same_caret_keeps_the_session() {
    let mut s = session("\n");
    keys(&mut s, "ifoo");
    let _ = s.apply_host_cursor_host(3, HostCursorCause::Other);
    keys(&mut s, "x");
    s.process_key_host(KeyEvent::new(Key::Escape, Modifiers::NONE));
    assert_eq!(s.engine().state().last_inserted_text(), "foox");
}

#[test]
fn command_line_ignores_the_caret() {
    let mut s = session("abc\n");
    keys(&mut s, ":");
    let _ = s.apply_host_cursor_host(2, HostCursorCause::Mouse);
    assert_eq!(s.mode(), Mode::CommandLine);
}
