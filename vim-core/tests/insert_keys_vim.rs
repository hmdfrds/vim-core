//! Insert mode keys and Ctrl-C as Vim's source has them, for what the
//! fidelity goldens cannot state: a viewport scrolled before the key, a
//! message that must stay absent, and the events a key emits.

use vim_core::effects::Effect;
use vim_core::execution::{
    parse_keys_from_string, HostSession, InputContext, ViewportInfo, VimEngine, VimTextDocument,
};
use vim_core::keymap::KeyEvent;
use vim_core::primitives::VimEvent;

fn feed(session: &mut HostSession, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = session.process_key_host(key);
    }
}

/// Insert `<PageUp>` keeps the column as `<PageDown>` does: Vim edit.c
/// `ins_pageup()` pages through move.c `onepage()`, which with
/// 'nostartofline' leaves the cursor on the curswant.
#[test]
fn insert_page_up_keeps_column() {
    let text = "abcdef\n".repeat(30);
    let mut session = HostSession::new(&text);
    session.set_viewport(ViewportInfo::new(20, 10, 80));
    feed(&mut session, "25G3|i<PageUp>X<Esc>");
    let before = &session.text()[..session.cursor_offset()];
    let line = before.matches('\n').count();
    let col = before.len() - before.rfind('\n').map_or(0, |i| i + 1);
    assert!(line < 24, "the page moved the cursor up, to line {line}");
    assert_eq!(
        (col, session.text().lines().nth(line)),
        (2, Some("abXcdef"))
    );
}

/// The InsertLeave events that leaving Insert with `exit` emits.
fn insert_leave_events(exit: KeyEvent) -> usize {
    let mut engine = VimEngine::new();
    let doc = VimTextDocument::new("hello");
    let mut press = |key| {
        let ctx = InputContext::new(&doc, 0).validate_clamped();
        engine.process(key, ctx)
    };
    let _ = press(KeyEvent::char('i'));
    press(exit)
        .effects()
        .iter()
        .filter(|e| {
            matches!(
                e,
                Effect::Event {
                    kind: VimEvent::InsertLeave
                }
            )
        })
        .count()
}

/// A typed Ctrl-C leaves Insert without InsertLeave: Vim edit.c `edit()`
/// skips `ins_apply_autocmds(EVENT_INSERTLEAVE)` for Ctrl-C, and
/// `:help i_CTRL-C` says so. Esc still triggers it.
#[test]
fn insert_ctrl_c_skips_insert_leave() {
    assert_eq!(insert_leave_events(KeyEvent::escape()), 1);
    assert_eq!(insert_leave_events(KeyEvent::ctrl('c')), 0);
}

/// A typed Ctrl-C leaves Insert with no message.
#[test]
fn insert_ctrl_c_shows_no_message() {
    let mut session = HostSession::new("hello");
    feed(&mut session, "iab<C-c>");
    assert_eq!((session.text(), session.errmsg()), ("abhello", None));
}

/// A typed Ctrl-C cancels a pending Normal command with no message: it
/// sets got_int, so normal.c `nv_at()` does not run a register and an
/// operator is dropped quietly.
#[test]
fn normal_ctrl_c_cancels_without_message() {
    for keys in ["<C-c>", "d<C-c>", "@<C-c>", "\"<C-c>"] {
        let mut session = HostSession::new("hello");
        feed(&mut session, keys);
        assert_eq!(
            (session.text(), session.errmsg()),
            ("hello", None),
            "{keys}"
        );
    }
}

/// `<Esc>` that takes an autoindent away keeps curswant at the end of the
/// indent (edit.c `ins_esc()`), so `j` goes to that column.
#[test]
fn esc_dropping_an_autoindent_keeps_curswant() {
    let mut session = HostSession::new("\t\n\nabcdefgh");
    let mut options = vim_core::primitives::VimOptions::default();
    options.set_autoindent(true);
    options.set_expandtab(true);
    options.set_tabstop(4);
    session.set_options(options);
    feed(&mut session, "A<CR><Esc>jj");
    assert_eq!(session.text(), "\t\n\n\nabcdefgh");
    assert_eq!(session.cursor_offset(), "\t\n\n\nabcd".len());
}

/// A line break in a block change copies what the first line grew by, from
/// the block column (ops.c `op_change()`): at the end of the lines that is
/// the text before the break, before text one character less of it. `I`
/// copies nothing once the cursor left the first line (`op_insert()`).
/// Neither moves the cursor from where Insert mode left it.
#[test]
fn a_line_break_in_a_block_insert() {
    for (keys, want, cursor) in [
        ("l<C-v>jcxy<CR>z<Esc>", "axy\nz\ncxy\n", 4),
        ("<C-v>jcxy<CR>z<Esc>", "xy\nzb\nxd\n", 3),
        ("<C-v>jIxy<CR>z<Esc>", "xy\nzab\ncd\n", 3),
    ] {
        let mut session = HostSession::new("ab\ncd\n");
        feed(&mut session, keys);
        assert_eq!(session.text(), want, "{keys}");
        assert_eq!(session.cursor_offset(), cursor, "{keys}");
    }
}

fn mode_after(text: &str, config: &str, keys: &str) -> (HostSession, vim_core::primitives::Mode) {
    let mut session = HostSession::new(text);
    if !config.is_empty() {
        let _ = session.source_config(config);
    }
    feed(&mut session, keys);
    let mode = session.engine().mode();
    (session, mode)
}

/// An Ex command run from Insert `<C-o>` returns to Insert right after it:
/// normal.c `normal_cmd()` ends with `edit(restart_edit)` once the command
/// line (`nv_colon()`) is done, as after any other command.
#[test]
fn ctrl_o_ex_command_returns_to_insert() {
    use vim_core::primitives::Mode;
    for (config, keys, want) in [
        ("", "ifoo<C-o>:echo 1<CR>", "foo\n"),
        ("", "ifoo<C-o>:s/f/g/<CR>", "goo\n"),
        ("inoremap <F2> <C-o>:echo 1<CR>", "ifoo<F2>", "foo\n"),
    ] {
        let (session, mode) = mode_after("\n", config, keys);
        assert_eq!(mode, Mode::Insert, "{keys}");
        assert_eq!(session.text(), want, "{keys}");
    }
    let (session, _) = mode_after("\n", "", "ifoo<C-o>:echo 1<CR>x");
    assert_eq!(session.text(), "foox\n");
}

/// `:normal` from Insert `<C-o>` runs its keys in Normal mode without
/// restarting Insert after each (ex_docmd.c `save_current_state()` clears
/// `restart_edit`, `restore_current_state()` puts it back), and Insert
/// restarts after the command line as after any other.
#[test]
fn ctrl_o_normal_returns_to_insert() {
    use vim_core::primitives::Mode;
    for (text, keys, want) in [
        ("abc\n", "i<C-o>:normal x<CR>Z", "Zbc\n"),
        ("ab\ncd\n", "i<C-o>:normal dd<CR>Z", "Zcd\n"),
        ("ab cd\n", "i<C-o>:normal! dw<CR>Z", "Zcd\n"),
        ("abc\n", "i<C-o>:normal! l<CR>Z", "aZbc\n"),
        ("abcd\n", "i<C-o>:normal xx<CR>Z", "Zcd\n"),
    ] {
        let (session, mode) = mode_after(text, "", keys);
        assert_eq!(mode, Mode::Insert, "{keys}");
        assert_eq!(session.text(), want, "{keys}");
    }
}

/// A change made from `<C-o>` is the one `.` repeats afterwards: the redo
/// buffer holds it, and the Insert restarted after it records nothing
/// (edit.c `edit()` sets `arrow_used` and keeps the redo buffer when
/// `restart_edit` is set).
#[test]
fn a_ctrl_o_change_is_what_dot_repeats() {
    let mut session = HostSession::new("z\nabc\n");
    feed(&mut session, "ifoo<C-o>x<Esc>j0.");
    assert_eq!(session.text(), "foo\nbc\n");
}

/// `<C-o>` ends the Insert's redo record as `<Esc>` does (edit.c
/// `ins_esc()`), so `.` after `<C-o><Esc>` or `<C-o><C-c>` types it.
/// vim-core leaves Insert on that `<Esc>`, where Vim's `nv_esc()` (normal.c)
/// restarts it and only `<C-c>` leaves: a known difference.
#[test]
fn ctrl_o_then_esc_keeps_the_insert_for_dot() {
    for keys in ["ifoo<C-o><Esc>j0.", "ifoo<C-o><C-c>j0."] {
        let mut session = HostSession::new("z\nabc\n");
        feed(&mut session, keys);
        assert_eq!(session.text(), "fooz\nfooabc\n", "{keys}");
    }
}

/// Insert `<C-o>` past the end of a line puts the cursor on the last
/// character, not in the first column, and elsewhere leaves it (edit.c
/// `ins_esc()`); curswant stays past the end, and the cursor goes back
/// past the end when the Insert restarts on that character (`edit()`,
/// `ins_at_eol`).
#[test]
fn ctrl_o_puts_the_cursor_on_the_last_character() {
    for (text, keys, want, cursor) in [
        ("\n", "ifoo<C-o>x", "fo\n", 2),
        ("z\n", "ifoo<C-o>x", "foo\n", 2),
        ("\n", "i<C-o>x", "\n", 0),
        ("ab\n", "Afoo<C-o>x", "abfo\n", 4),
        ("abcdef\nab\n", "jA<C-o>kx", "abxcdef\nab\n", 3),
        ("ab\n", "A<C-o>:echo<CR>x", "abx\n", 3),
        ("ab\n", "A<C-o>lx", "abx\n", 3),
        ("ab\n", "i<C-o>$x", "abx\n", 3),
        ("abc\n", "i<C-o>ex", "abxc\n", 3),
    ] {
        let mut session = HostSession::new(text);
        feed(&mut session, keys);
        assert_eq!(session.text(), want, "{keys}");
        assert_eq!(session.cursor_offset(), cursor, "{keys}");
    }
}

/// A command line from Insert `<C-o>` that is cancelled runs nothing, and
/// Insert restarts as after a command: `nv_colon()` and `nv_search()`
/// (normal.c) get no line from `getcmdline()` (ex_getln.c) and leave
/// `restart_edit` set, so `normal_cmd()` ends in `edit()`.
#[test]
fn a_cancelled_ctrl_o_command_line_returns_to_insert() {
    use vim_core::primitives::Mode;
    for keys in [
        "Afoo<C-o>:<Esc>x",
        "Afoo<C-o>:ec<C-c>x",
        "Afoo<C-o>:<BS>x",
        "Afoo<C-o>/oo<Esc>x",
    ] {
        let (session, mode) = mode_after("ab\n", "", keys);
        assert_eq!(mode, Mode::Insert, "{keys}");
        assert_eq!(session.text(), "abfoox\n", "{keys}");
    }
}

/// `CTRL-T`, `CTRL-D` and `0 CTRL-D` move the insert start with the text
/// (indent.c `change_indent()`), so `CTRL-U` and `CTRL-W` after them stop
/// where the Insert began.
#[test]
fn indent_keys_move_the_insert_start() {
    for (text, keys, want) in [
        ("foo", ":set sw=4 et<CR>A bar<C-t><C-u>", "    foo"),
        ("foo", ":set sw=8 ts=8 noet<CR>A bar<C-t><C-u>", "\tfoo"),
        ("    foo", ":set sw=4 et<CR>A bar<C-d><C-u>", "foo"),
        ("\t\tfoo", ":set sw=8 ts=8 noet<CR>A bar<C-d><C-u>", "\tfoo"),
        ("foo", ":set sw=4 et<CR>Abar<C-t><C-w>", "    foo"),
        ("    foo", ":set sw=4 et<CR>Abar<C-d><C-w>", "foo"),
        // Text the Insert did not type stays when the cursor is before it.
        ("foo", ":set sw=4 et<CR>Ibar<C-t><C-u>", "    foo"),
    ] {
        let mut s = HostSession::new(text);
        feed(&mut s, keys);
        assert_eq!(s.text(), want, "{text:?} {keys}");
    }
}
