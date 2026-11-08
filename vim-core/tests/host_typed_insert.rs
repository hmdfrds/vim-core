//! Insert mode typed by the host (`NativeInsert`): the host types and moves
//! its caret, the engine records.

use vim_core::execution::{ExternalEdit, ExternalEditKind, HostCursorCause, HostSession};
use vim_core::keymap::{Key, KeyEvent, Modifiers};
use vim_core::primitives::{Offset, Range};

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

fn esc(s: &mut HostSession) {
    s.process_key_host(KeyEvent::new(Key::Escape, Modifiers::NONE));
}

fn last_inserted(s: &HostSession) -> String {
    s.engine().state().last_inserted_text().to_owned()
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

/// A host edit of `kind` that `i` starts the session with, then `.` on the
/// next line.
fn first_edit_then_dot(kind: ExternalEditKind) -> (String, String) {
    let mut s = session("x\nx\n");
    keys(&mut s, "i");
    s.apply_external_edit(0, 0, "hello");
    s.set_cursor_offset(5);
    let _ = s.notify_external_edit_host(ExternalEdit::new(
        Range::new(Offset::new(0), Offset::new(0)),
        "hello",
        Offset::new(5),
        kind,
    ));
    esc(&mut s);
    keys(&mut s, "j0.");
    (last_inserted(&s), s.text().to_owned())
}

/// The first edit of an empty session is at the cursor, not before the
/// insert, so `.` repeats it.
#[test]
fn first_typed_edit_of_a_session_repeats() {
    assert_eq!(
        first_edit_then_dot(ExternalEditKind::Typed),
        ("hello".to_owned(), "hellox\nhellox\n".to_owned())
    );
    assert_eq!(
        first_edit_then_dot(ExternalEditKind::Completion),
        ("hello".to_owned(), "hellox\nhellox\n".to_owned())
    );
}

/// The host types each character of `text` at its caret.
fn host_type(s: &mut HostSession, text: &str) {
    for c in text.chars() {
        let at = s.cursor_offset();
        let mut buf = [0u8; 4];
        let t = c.encode_utf8(&mut buf);
        host_edit(s, KeyEvent::char(c), at, 0, t, at + t.len());
    }
}

fn host_caret(s: &mut HostSession, caret: usize, key: KeyEvent) {
    let _ = s.apply_host_cursor_host(caret, HostCursorCause::Key(key));
}

fn left() -> KeyEvent {
    KeyEvent::new(Key::Left, Modifiers::NONE)
}

#[test]
fn typed_text_repeats_with_dot() {
    let mut s = session("\tfoo\n\tbar\n");
    s.set_cursor_offset(1);
    keys(&mut s, "i");
    host_type(&mut s, "hello");
    esc(&mut s);
    assert_eq!(last_inserted(&s), "hello");
    keys(&mut s, "j0.");
    assert_eq!(s.text(), "\thellofoo\nhello\tbar\n");
}

#[test]
fn count_repeats_typed_text() {
    let mut s = session("\tx\n");
    s.set_cursor_offset(1);
    keys(&mut s, "3i");
    host_type(&mut s, "hi");
    esc(&mut s);
    assert_eq!(s.text(), "\thihihix\n");
}

#[test]
fn backspace_removes_typed_text_from_the_repeat() {
    let mut s = session("x\n");
    keys(&mut s, "i");
    host_type(&mut s, "abc");
    let at = s.cursor_offset();
    host_edit(&mut s, KeyEvent::backspace(), at - 1, 1, "", at - 1);
    esc(&mut s);
    assert_eq!(last_inserted(&s), "ab");
}

#[test]
fn auto_closed_bracket_is_part_of_the_repeat() {
    let mut s = session("\tfoo \n");
    s.set_cursor_offset(4);
    keys(&mut s, "i");
    // The host types "()" for "(" with the caret between.
    host_edit(&mut s, KeyEvent::char('('), 4, 0, "()", 5);
    esc(&mut s);
    assert_eq!(last_inserted(&s), "()");
    keys(&mut s, ".");
    assert_eq!(s.text(), "\tfoo()() \n");
}

#[test]
fn typing_inside_and_over_the_closer() {
    let mut s = session("\n");
    keys(&mut s, "i");
    host_edit(&mut s, KeyEvent::char('('), 0, 0, "()", 1);
    host_type(&mut s, "x");
    // Typing ")" over the closer only moves the host caret.
    host_caret(&mut s, 3, KeyEvent::char(')'));
    host_type(&mut s, ";");
    esc(&mut s);
    assert_eq!(last_inserted(&s), "(x);");
}

#[test]
fn an_arrow_over_the_closer_restarts_the_repeat() {
    let mut s = session("\n");
    keys(&mut s, "i");
    host_edit(&mut s, KeyEvent::char('('), 0, 0, "()", 1);
    host_type(&mut s, "x");
    host_caret(&mut s, 3, KeyEvent::new(Key::Right, Modifiers::NONE));
    host_type(&mut s, ";");
    esc(&mut s);
    assert_eq!(last_inserted(&s), ";");
}

#[test]
fn backspace_between_a_pair_removes_both() {
    let mut s = session("\n");
    keys(&mut s, "i");
    host_type(&mut s, "a");
    host_edit(&mut s, KeyEvent::char('('), 1, 0, "()", 2);
    host_edit(&mut s, KeyEvent::backspace(), 1, 2, "", 1);
    esc(&mut s);
    assert_eq!(last_inserted(&s), "a");
}

#[test]
fn an_arrow_restarts_the_repeat() {
    let mut s = session("\n");
    keys(&mut s, "i");
    host_type(&mut s, "ab");
    host_caret(&mut s, 1, left());
    host_type(&mut s, "c");
    esc(&mut s);
    assert_eq!(s.text(), "acb\n");
    assert_eq!(last_inserted(&s), "c");
}

/// `<C-g>U<Left>` keeps the session: the text typed after it lands inside
/// the repeat text (Vim's edit.c `ins_left()` with `dont_sync_undo`).
#[test]
fn ctrl_g_u_left_keeps_the_session() {
    let mut s = session("\nfoo\n");
    keys(&mut s, "i");
    host_type(&mut s, "foo()");
    s.process_key_host(KeyEvent::ctrl('g'));
    keys(&mut s, "U");
    host_caret(&mut s, 4, left());
    host_type(&mut s, "x");
    esc(&mut s);
    assert_eq!(s.text(), "foo(x)\nfoo\n");
    assert_eq!(last_inserted(&s), "foo(x)");
}

#[test]
fn enter_indent_is_reindented_by_dot() {
    let mut s = session("\tfoo\n");
    s.set_cursor_offset(4);
    keys(&mut s, "a");
    host_edit(&mut s, KeyEvent::enter(), 4, 0, "\n\t", 6);
    host_type(&mut s, "x");
    esc(&mut s);
    assert_eq!(last_inserted(&s), "\n\tx");
    assert_eq!(s.engine().state().last_insert_indent_lens(), &[1]);
}

/// A typed tab after a line break is text, not the autoindent `.` redoes.
#[test]
fn typed_indent_after_enter_is_text() {
    let mut s = session("foo\n");
    s.set_cursor_offset(2);
    keys(&mut s, "a");
    host_edit(&mut s, KeyEvent::enter(), 3, 0, "\n", 4);
    host_edit(
        &mut s,
        KeyEvent::new(Key::Tab, Modifiers::NONE),
        4,
        0,
        "\t",
        5,
    );
    esc(&mut s);
    assert_eq!(last_inserted(&s), "\n\t");
    assert_eq!(s.engine().state().last_insert_indent_lens(), &[0]);
}

#[test]
fn a_session_typed_by_the_host_is_one_undo_step() {
    let mut s = session("\tfoo\n");
    s.set_cursor_offset(4);
    keys(&mut s, "a");
    host_type(&mut s, " bar");
    esc(&mut s);
    assert_eq!(s.text(), "\tfoo bar\n");
    keys(&mut s, "u");
    assert_eq!(s.text(), "\tfoo\n");
}

#[test]
fn ctrl_u_after_typed_text_deletes_back_to_the_insert_start() {
    let mut s = session("\tfoo bar\n");
    s.set_cursor_offset(8);
    keys(&mut s, "a");
    host_type(&mut s, " baz");
    s.process_key_host(KeyEvent::ctrl('u'));
    assert_eq!(s.text(), "\tfoo bar\n");
}

/// Typed text completes an abbreviation the engine expands on the
/// non-keyword character it types.
#[test]
fn an_abbreviation_sees_the_typed_word() {
    let mut s = session("\tx\n");
    s.engine_mut().set_native_insert(true);
    keys(&mut s, ":iabbrev teh the");
    s.process_key_host(KeyEvent::new(Key::Enter, Modifiers::NONE));
    s.set_cursor_offset(1);
    keys(&mut s, "a");
    host_type(&mut s, " teh");
    keys(&mut s, " ");
    assert_eq!(s.text(), "\tx the \n");
}

/// The engine formats a line the host typed up to 'textwidth' as it
/// formats its own typing.
#[test]
fn textwidth_formats_typed_text_as_engine_text() {
    let mut e = session("\n");
    e.source_config("set tw=10 fo=t");
    keys(&mut e, "iaaaa bbbbc cc");
    esc(&mut e);

    let mut s = session("\n");
    s.engine_mut().set_native_insert(true);
    s.source_config("set tw=10 fo=t");
    keys(&mut s, "i");
    host_type(&mut s, "aaaa bbbbc");
    keys(&mut s, " cc");
    esc(&mut s);
    assert!(
        e.text().matches('\n').count() > 1,
        "reference wraps: {:?}",
        e.text()
    );
    assert_eq!(s.text(), e.text());
}

/// Runs `steps` twice, once with the engine typing everything and once with
/// the host typing the `Host` steps, and compares text and the repeat text.
enum Step<'a> {
    Engine(&'a str),
    Ctrl(char),
    Host(&'a str),
    Esc,
}

fn both_ways(text: &str, cursor: usize, steps: &[Step<'_>]) -> (HostSession, HostSession) {
    let mut e = session(text);
    let mut s = session(text);
    s.engine_mut().set_native_insert(true);
    e.set_cursor_offset(cursor);
    s.set_cursor_offset(cursor);
    for step in steps {
        match step {
            Step::Engine(k) => {
                keys(&mut e, k);
                keys(&mut s, k);
            }
            Step::Ctrl(c) => {
                e.process_key_host(KeyEvent::ctrl(*c));
                s.process_key_host(KeyEvent::ctrl(*c));
            }
            Step::Host(t) => {
                keys(&mut e, t);
                host_type(&mut s, t);
            }
            Step::Esc => {
                esc(&mut e);
                esc(&mut s);
            }
        }
    }
    (e, s)
}

/// `.` after `<C-w>` types the `<C-w>` again, which Vim puts in the redo
/// buffer (edit.c `ins_bs()`), host-typed or not.
#[test]
fn ctrl_w_then_typing_repeats_like_vim() {
    use Step::*;
    let (e, s) = both_ways(
        "\tfoo\n\tbar\n",
        4,
        &[
            Engine("a"),
            Host(" baz qux"),
            Ctrl('w'),
            Host("x"),
            Esc,
            Engine("j."),
        ],
    );
    assert_eq!(s.text(), "\tfoo baz x\n\tbar baz x\n");
    assert_eq!(e.text(), s.text());
}

#[test]
fn ctrl_t_then_typing_keeps_the_typed_text() {
    use Step::*;
    let (e, s) = both_ways(
        "\tfoo\n",
        4,
        &[Engine("a"), Host("x"), Ctrl('t'), Host("y"), Esc],
    );
    assert_eq!(s.text(), e.text());
    assert_eq!(last_inserted(&s), last_inserted(&e));
}

/// `ifoo<Left>`, then a completion at the caret: `.` repeats the completion
/// (Vim's redo buffer holds what was inserted after the arrow, edit.c
/// `start_arrow()`).
#[test]
fn completion_after_an_engine_arrow_repeats() {
    let mut s = session("\n\n");
    keys(&mut s, "ifoo");
    s.process_key_host(left());
    let at = s.cursor_offset();
    assert_eq!(at, 2);
    s.apply_external_edit(at, 0, "XY");
    s.set_cursor_offset(at + 2);
    let _ = s.notify_external_edit_host(ExternalEdit::new(
        Range::new(Offset::new(at), Offset::new(at)),
        "XY",
        Offset::new(at + 2),
        ExternalEditKind::Completion,
    ));
    esc(&mut s);
    assert_eq!(last_inserted(&s), "XY");
}

/// `i`, a typed edit of `abc`, Esc, `j.`: only the kinds recorded for `.`
/// repeat it.
#[test]
fn only_repeat_kinds_join_the_session() {
    for (kind, repeated) in [
        (ExternalEditKind::Typed, true),
        (ExternalEditKind::Completion, true),
        (ExternalEditKind::HostNotified, false),
    ] {
        let mut s = session("\n\n");
        keys(&mut s, "i");
        s.apply_external_edit(0, 0, "abc");
        s.set_cursor_offset(3);
        let _ = s.notify_external_edit_host(ExternalEdit::new(
            Range::new(Offset::new(0), Offset::new(0)),
            "abc",
            Offset::new(3),
            kind,
        ));
        esc(&mut s);
        keys(&mut s, "j.");
        let expected = if repeated { "abc\nabc\n" } else { "abc\n\n" };
        assert_eq!(s.text(), expected, "{kind:?}");
    }
}

/// A completion that starts the session, then engine typing: `.` repeats
/// both.
#[test]
fn completion_first_then_engine_typing() {
    let mut s = session("\n\n");
    keys(&mut s, "i");
    s.apply_external_edit(0, 0, "abc");
    s.set_cursor_offset(3);
    let _ = s.notify_external_edit_host(ExternalEdit::new(
        Range::new(Offset::new(0), Offset::new(0)),
        "abc",
        Offset::new(3),
        ExternalEditKind::Completion,
    ));
    keys(&mut s, "d");
    esc(&mut s);
    assert_eq!(last_inserted(&s), "abcd");
}

/// A host caret move ends the `.` record as an engine arrow key does (edit.c
/// `start_arrow()`): `<Esc>` right after it skips the count and keeps the
/// text typed before it, and text typed after it is what `.` and the count
/// repeat (`stop_arrow()`).
#[test]
fn a_host_caret_move_ends_the_record_as_an_arrow_does() {
    for (start, typed, after, want, inserted) in [
        ("3i", "foo", "", "fooabc\nafoofoofoobc", "foo"),
        ("A", "foo", "X", "abcfoXo\nabXc", "X"),
        ("3A", "de", "X", "abcdXXXe\nabXc", "X"),
    ] {
        let mut s = session("abc\nabc");
        keys(&mut s, start);
        host_type(&mut s, typed);
        let at = s.cursor_offset() - 1;
        s.set_cursor_offset(at);
        host_caret(&mut s, at, left());
        host_type(&mut s, after);
        esc(&mut s);
        assert_eq!(last_inserted(&s), inserted, "{start}{typed}<Left>{after}");
        keys(&mut s, "j.");
        assert_eq!(s.text(), want, "{start}{typed}<Left>{after}");
    }
}
