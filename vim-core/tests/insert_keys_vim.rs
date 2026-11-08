//! Insert mode keys and Ctrl-C as Vim's source has them, for what the
//! fidelity goldens cannot state: a viewport scrolled before the key, a
//! message that must stay absent, and the events a key emits.

use vim_core::execution::{parse_keys_from_string, HostSession, ViewportInfo};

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
