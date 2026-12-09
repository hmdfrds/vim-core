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
