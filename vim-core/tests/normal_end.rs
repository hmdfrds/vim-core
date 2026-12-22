//! How `:normal` ends and where it starts. Vim's getchar.c `vgetorpeek()`
//! returns `<Esc>` once its keys run out, `<C-c>` on a command line, until
//! the command is done; ex_docmd.c `ex_normal()` moves the cursor only with
//! a range, and puts the typeahead away while it runs.

use vim_core::execution::{parse_keys_from_string, HostSession};
use vim_core::primitives::Mode;

/// The session after the `:` command `setup` and then `keys`.
fn after(text: &str, setup: &str, keys: &str) -> HostSession {
    let mut s = HostSession::new(text);
    if !setup.is_empty() {
        feed(&mut s, &format!(":{setup}<CR>"));
    }
    feed(&mut s, keys);
    s
}

fn feed(s: &mut HostSession, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = s.process_key_host(key);
    }
}

#[track_caller]
fn check(cases: &[(&str, &str, &str, usize)]) {
    for &(text, keys, want, cursor) in cases {
        let s = after(text, "", keys);
        assert_eq!(s.text(), want, "{keys}");
        assert_eq!(s.cursor_offset(), cursor, "{keys}");
        assert_eq!(s.engine().mode(), Mode::Normal, "{keys}");
        assert!(!s.engine().undo_tree().has_pending_group(), "{keys}");
    }
}

/// The Insert ends as with `<Esc>`: one undo step, and `.` types it again.
#[test]
fn an_insert_ends_with_the_keys() {
    check(&[
        ("foo\nbar\n", ":norm A;<CR>", "foo;\nbar\n", 3),
        ("foo\nbar\n", ":norm A;<CR>u", "foo\nbar\n", 2),
        ("foo\nbar\n", ":norm A;<CR>j.", "foo;\nbar;\n", 8),
        ("foo\nbar", ":%norm A;<CR>", "foo;\nbar;", 8),
        ("foo\nbar", ":%norm A;<CR>u", "foo\nbar", 2),
        ("abc\n", ":norm Rxy<CR>", "xyc\n", 1),
        ("abc\n", ":norm gRxy<CR>", "xyc\n", 1),
        ("abc def\n", ":norm cw<CR>", " def\n", 0),
        ("abc\ndef\n", ":norm <lt>C-v>jIx<CR>", "xabc\nxdef\n", 0),
        // `<C-v>` takes the first <Esc>.
        ("abc\n", ":norm i<lt>C-v><CR>", "\u{1b}abc\n", 0),
        ("abc\n", ":norm i<lt>C-r><CR>", "abc\n", 0),
        // restore_current_state() drops the return of its `<C-o>`.
        ("abc\n", ":norm iq<lt>C-o><CR>lx", "qbc\n", 1),
    ]);
}

/// A command that waits for a key goes, and with it an operator, as the
/// `oparg` of `exec_normal()`.
#[test]
fn an_unfinished_command_is_dropped() {
    for keys in [
        "d", "3", "\"a", "f", "di", "r", "q", "z", "m", "@", "g", "\"a2d",
    ] {
        let s = after("abc def\n", "", &format!(":norm {keys}<CR>w"));
        assert_eq!(s.text(), "abc def\n", "{keys}");
        assert_eq!(s.cursor_offset(), 4, "{keys}");
        assert_eq!(s.engine().mode(), Mode::Normal, "{keys}");
    }
    check(&[
        ("abc def\n", ":norm :s/a/b<CR>x", "bc def\n", 0),
        ("abc def\n", ":norm /def<CR>x", "bc def\n", 0),
        ("aaa\n", ":norm :s/a/b/gc<lt>CR><CR>x", "aa\n", 0),
    ]);
}

/// Visual mode is no command: it stays, without the one that waits.
#[test]
fn visual_mode_stays() {
    for keys in ["v", "vf", "vi", "v3"] {
        let mut s = after("abc def\n", "", &format!(":norm {keys}<CR>l"));
        assert!(s.engine().mode().is_visual(), "{keys}");
        assert_eq!(s.cursor_offset(), 1, "{keys}");
        feed(&mut s, "d");
        assert_eq!(s.text(), "c def\n", "{keys}");
    }
}

/// "When no range given, execute it just once, without positioning the
/// cursor first." (`ex_normal()`)
#[test]
fn without_a_range_it_starts_at_the_cursor() {
    check(&[
        ("abcdef\n", "ll:norm x<CR>", "abdef\n", 2),
        ("abcdef\n", "ll:.norm x<CR>", "bcdef\n", 0),
        ("abcdef\nabc\n", "ll:2norm x<CR>", "abcdef\nbc\n", 7),
        ("abcdef\nabc\n", "ll:g/a/norm x<CR>", "bcdef\nbc\n", 6),
        ("abcdef\nabcd\n", "ll:2|norm lx<CR>", "abcdef\nacd\n", 8),
        ("abcdef\n", "ll:norm x<CR>@:", "abef\n", 2),
    ]);
}

/// The keys behind it wait until it has ended.
#[test]
fn a_macro_and_a_mapping_go_on_after_it() {
    check(&[
        ("foo\nbar\n", "qq:norm A;<CR>jq@qx", "foo;\nbar;\n", 10),
        // The error in it ends its own keys only.
        ("foo\nbar\n", "qq:norm fzix<CR>jq0k@qx", "xxfoo\nar\n", 6),
    ]);
    let s = after("foo\nbar\n", "nnoremap Z :norm A;<lt>CR>jx", "Z");
    assert_eq!(s.text(), "foo;\nba\n");
    assert_eq!(s.engine().mode(), Mode::Normal);
}

/// "When an incomplete mapping is present, behave like it timed out."
#[test]
fn a_mapping_that_waits_times_out() {
    for (setup, keys, want) in [
        ("nnoremap xx dd", ":norm x<CR>", "bc\n"),
        ("nnoremap gz x", ":norm g<CR>l", "abc\n"),
        ("inoremap jk <lt>Esc>", ":norm ij<CR>l", "jabc\n"),
        ("nnoremap xx iq", ":norm xx<CR>", "qabc\n"),
    ] {
        let s = after("abc\n", setup, keys);
        assert_eq!(s.text(), want, "{keys}");
        assert_eq!(s.engine().mode(), Mode::Normal, "{keys}");
        assert!(!s.engine().has_pending_mapping(), "{keys}");
    }
}

/// The Insert or Visual mode it runs in goes on: `<C-o>` restarts it as
/// edit.c `edit()` does, and `<Cmd>` never left it
/// (`restore_current_state()`).
#[test]
fn the_mode_it_runs_in_goes_on() {
    for (setup, keys, want) in [
        ("", "i<C-o>:norm A;<CR>Z", "foo barZ;\n"),
        ("", "A<C-o>:norm A;<CR>Z", "foo bar;Z\n"),
        ("inoremap Q <lt>Cmd>norm x<lt>CR>", "aZQY", "fZYo bar\n"),
        ("inoremap Q <lt>Cmd>norm A;<lt>CR>", "aZQY", "fZoo barY;\n"),
        ("inoremap Q <lt>Cmd>norm x<lt>CR>", "RZQY", "ZY bar\n"),
    ] {
        let s = after("foo bar\n", setup, keys);
        assert_eq!(s.text(), want, "{setup} {keys}");
        assert!(!s.engine().mode().is_normal(), "{setup} {keys}");
    }
    let s = after("foo bar\n", "vnoremap X <lt>Cmd>norm! e<lt>CR>", "vXd");
    assert_eq!(s.text(), " bar\n");
}
