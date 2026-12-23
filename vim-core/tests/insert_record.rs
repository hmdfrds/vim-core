//! The Insert record: what each key of an Insert session did, typed again
//! by `.`, a count, `<C-a>` and `<C-r>.`, whether the engine or the host
//! typed the session.

use vim_core::execution::{parse_keys_from_string, ExternalEdit, ExternalEditKind, HostSession};
use vim_core::keymap::{Key, KeyEvent, Modifiers};
use vim_core::primitives::{Mode, Offset, Range};
use vim_core::state::{InsertStroke, SelectionExtent};

fn session(text: &str) -> HostSession {
    let mut s = HostSession::new(text);
    s.set_shadow_text(text);
    s
}

fn keys(s: &mut HostSession, keys: &str) {
    for key in parse_keys_from_string(keys) {
        s.process_key_host(key);
    }
}

fn key(k: Key) -> KeyEvent {
    KeyEvent::new(k, Modifiers::NONE)
}

/// The host replaces `del` bytes at `offset` with `text` for `key` and
/// leaves its caret at `caret`, then reports it.
fn host_edit(
    s: &mut HostSession,
    key: KeyEvent,
    offset: usize,
    del: usize,
    text: &str,
    caret: usize,
) {
    s.apply_external_edit(offset, del, text);
    s.set_cursor_offset(caret);
    let _ = s.reconcile_typed_edit_host(
        ExternalEdit::new(
            Range::new(Offset::new(offset), Offset::new(offset + del)),
            text,
            Offset::new(caret),
            ExternalEditKind::Typed,
        ),
        key,
    );
}

fn host_char(s: &mut HostSession, c: char) {
    let at = s.cursor_offset();
    host_edit(
        s,
        KeyEvent::char(c),
        at,
        0,
        c.encode_utf8(&mut [0; 4]),
        at + c.len_utf8(),
    );
}

fn host_backspace(s: &mut HostSession) {
    let at = s.cursor_offset();
    host_edit(s, key(Key::Backspace), at - 1, 1, "", at - 1);
}

fn host_delete(s: &mut HostSession) {
    let at = s.cursor_offset();
    host_edit(s, key(Key::Delete), at, 1, "", at);
}

fn native(text: &str) -> HostSession {
    let mut s = session(text);
    s.engine_mut().set_native_insert(true);
    s
}

/// `.` of a session that backspaced from the end of the line types the
/// backspaces again (edit.c `ins_bs()` puts them in the redo buffer).
#[test]
fn dot_backspaces_from_the_end_like_the_first_line() {
    let mut s = native("\tabc\n\tabc");
    keys(&mut s, "A");
    host_backspace(&mut s);
    host_backspace(&mut s);
    host_char(&mut s, 'x');
    keys(&mut s, "<Esc>j.");
    assert_eq!(s.text(), "\tax\n\tax");
}

/// `.` of a session that deleted after the cursor deletes again.
#[test]
fn dot_types_a_delete_again() {
    let mut s = native("\tab\n\tab");
    keys(&mut s, "I");
    host_delete(&mut s);
    host_char(&mut s, 'x');
    keys(&mut s, "<Esc>j.");
    assert_eq!(s.text(), "\txb\n\txb");
}

/// A count types the next round at the caret, inside the bracket the host
/// closed, as typing the keys again does: Vim types the rounds from the
/// redo buffer where the cursor is (edit.c `ins_esc()`, getchar.c
/// `start_redo_ins()`).
#[test]
fn count_types_inside_an_auto_closed_bracket() {
    let mut s = native("\ta");
    keys(&mut s, "2A");
    let at = s.cursor_offset();
    host_edit(&mut s, KeyEvent::char('('), at, 0, "()", at + 1);
    host_char(&mut s, 'x');
    keys(&mut s, "<Esc>");
    assert_eq!(s.text(), "\ta(x(x))");
    assert_eq!(s.mode(), Mode::Normal);
    assert_eq!(s.cursor_offset(), 5);
}

/// A typed closer the host only stepped over is recorded as that step: a
/// count's next round types after it, and the closer is part of `".`.
#[test]
fn a_stepped_over_closer_repeats_as_a_step() {
    let mut s = native("\ta");
    keys(&mut s, "2A");
    let at = s.cursor_offset();
    host_edit(&mut s, KeyEvent::char('('), at, 0, "()", at + 1);
    host_char(&mut s, 'x');
    let at = s.cursor_offset();
    host_edit(&mut s, KeyEvent::char(')'), at, 0, "", at + 1);
    host_char(&mut s, 'y');
    keys(&mut s, "<Esc>");
    assert_eq!(s.text(), "\ta(x)y(x)y");

    let mut s = native("\ta\n\tb");
    keys(&mut s, "A");
    let at = s.cursor_offset();
    host_edit(&mut s, KeyEvent::char('('), at, 0, "()", at + 1);
    host_char(&mut s, 'x');
    let at = s.cursor_offset();
    host_edit(&mut s, KeyEvent::char(')'), at, 0, "", at + 1);
    keys(&mut s, "<Esc>");
    assert_eq!(s.engine().state().last_inserted_text(), "(x)");
    keys(&mut s, "j.");
    assert_eq!(s.text(), "\ta(x)\n\tb(x)");
}

/// With the engine's auto-pairs set to the host's, a pair the host closed
/// is the key: the engine's own typing of it makes the same edit, so `.`
/// types the key with the engine's rules where it repeats, which close
/// nothing before a letter. So is a backspace that deletes the pair.
#[test]
fn a_pair_the_engine_also_closes_records_the_key() {
    let mut s = native("x\nbc");
    s.engine_mut()
        .options_mut()
        .set_auto_pairs(Some(vim_core::primitives::AutoPairs::default()));
    keys(&mut s, "a");
    host_edit(&mut s, KeyEvent::char('('), 1, 0, "()", 2);
    host_char(&mut s, 'x');
    host_edit(&mut s, KeyEvent::char('['), 3, 0, "[]", 4);
    host_edit(&mut s, key(Key::Backspace), 3, 2, "", 3);
    keys(&mut s, "<Esc>");
    assert_eq!(s.text(), "x(x)\nbc");
    assert_eq!(
        s.engine().state().last_insert_strokes(),
        &[
            InsertStroke::Key(KeyEvent::char('(')),
            InsertStroke::Key(KeyEvent::char('x')),
            InsertStroke::Key(KeyEvent::char('[')),
            InsertStroke::Key(key(Key::Backspace)),
        ]
    );
    keys(&mut s, "j0.");
    assert_eq!(s.text(), "x(x)\nb(xc");
}

/// An auto-closed bracket is an edit of the record; a typed key is a key.
#[test]
fn host_keys_record_keys_and_edits() {
    let mut s = native("");
    keys(&mut s, "i");
    host_edit(&mut s, KeyEvent::char('('), 0, 0, "()", 1);
    host_char(&mut s, 'x');
    keys(&mut s, "<Esc>");
    assert_eq!(
        s.engine().state().last_insert_strokes(),
        &[
            InsertStroke::Edit {
                back: 0,
                forward: 0,
                back_lines: 0,
                forward_lines: 0,
                text: "()".into(),
                cursor: 1
            },
            InsertStroke::Key(KeyEvent::char('x')),
        ]
    );
}

/// A key typed over a selection records the selection, and `.` deletes as
/// much from the cursor again before typing it.
#[test]
fn a_key_over_a_selection_repeats() {
    let mut s = native("abcd\nabcd");
    keys(&mut s, "i");
    s.apply_external_edit(0, 2, "x");
    s.set_cursor_offset(1);
    let _ = s.engine_mut().reconcile_selected_edit(
        ExternalEdit::new(
            Range::new(Offset::new(0), Offset::new(2)),
            "x",
            Offset::new(1),
            ExternalEditKind::Typed,
        ),
        KeyEvent::char('x'),
    );
    keys(&mut s, "<Esc>");
    assert_eq!(
        s.engine().state().last_insert_strokes(),
        &[InsertStroke::Selected {
            extent: SelectionExtent {
                lines: 0,
                columns: 2,
                to_line_end: false,
                caret_first: true,
            },
            key: KeyEvent::char('x'),
            beyond: false,
        }]
    );
    keys(&mut s, "j0.");
    assert_eq!(s.text(), "xcd\nxcd");
}

/// `.` types `<C-w>` again (edit.c `ins_bs()`), so it erases the word
/// before the cursor where it repeats.
#[test]
fn dot_after_ctrl_w_erases_again() {
    let mut s = session("one\ntwo");
    keys(&mut s, "A three<C-w>four<Esc>j.");
    assert_eq!(s.text(), "one four\ntwo four");
}

/// `<C-o>.` repeats the change before the Insert session while the session
/// is still recording: normal.c `nv_dot()` calls `start_redo()` with
/// `old_redo` when `restart_edit` is set and no arrow was used, and
/// getchar.c `read_redo()` then reads `old_redobuff`, which
/// `ResetRedobuff()` saved when the session started.
#[test]
fn ctrl_o_dot_repeats_the_change_before_the_session() {
    let mut s = session("x\nab");
    keys(&mut s, "ifoo<Esc>j0iZ<C-o>.");
    assert_eq!(s.text(), "foox\nZfooab");
    assert_eq!(s.mode(), Mode::Insert);
}

/// After an arrow, edit.c `start_arrow()` has stored the session's text as
/// the redo buffer and `nv_dot()` reads it: `<C-o>.` types the session's
/// own text again.
#[test]
fn ctrl_o_dot_after_an_arrow_repeats_the_session() {
    let mut s = session("ab");
    keys(&mut s, "0iZ<Left><C-o>.");
    assert_eq!(s.text(), "ZZab");
    assert_eq!(s.mode(), Mode::Insert);
}

/// An arrow closes the record; the next change starts a new one with `i`
/// (edit.c `stop_arrow()`), never at the arrow itself.
#[test]
fn an_arrow_restarts_the_record_at_the_next_change() {
    let mut s = session("ab\nab");
    keys(&mut s, "Ax<Left>");
    assert!(s
        .engine()
        .state()
        .insert_state()
        .is_some_and(|is| is.record().is_closed()));
    keys(&mut s, "y<Esc>j0.");
    assert_eq!(s.text(), "abyx\nyab");
}

/// `<C-a>` types the last record again and records what it typed.
#[test]
fn ctrl_a_types_the_last_record() {
    let mut s = session("\n\n");
    keys(&mut s, "ifoo<BS>x<Esc>joa<C-a><Esc>j.");
    assert_eq!(s.text(), "fox\n\nafox\n\nafox");
}

/// A counted insert's further rounds are not recorded: `".` and `.` hold
/// one round.
#[test]
fn a_count_is_typed_but_not_recorded() {
    let mut s = session("\n");
    keys(&mut s, "3ia<BS>b<Esc>");
    assert_eq!(s.text(), "bbb\n");
    assert_eq!(s.engine().state().last_inserted_text(), "b");
    keys(&mut s, "j.");
    assert_eq!(s.text(), "bbb\nbbb");
}

/// A Backspace that only moved back in Replace mode is in the record, so a
/// count moves back again, across the line break of the line Replace
/// started on (edit.c `ins_bs()`: `dec_cursor()` in Replace mode).
#[test]
fn a_count_repeats_a_leading_replace_backspace() {
    let mut s = session("ode\nng.");
    s.set_cursor_offset(6);
    keys(&mut s, "3R<BS><Esc>");
    assert_eq!(s.text(), "ode\nng.");
    assert_eq!(s.cursor_offset(), 2);
}
