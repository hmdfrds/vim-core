//! How the Insert commands that wait for a key end on one they do not know:
//! the wait is over and the keys after it are typed.

use vim_core::execution::{
    parse_keys_from_string, HostRequest, HostSession, VimEngine, VimHost, VimSession,
};
use vim_core::primitives::{CompletionKind, Mode, RegisterName};

fn feed(session: &mut HostSession, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = session.process_key_host(key);
    }
}

fn run(text: &str, keys: &str) -> HostSession {
    let mut session = HostSession::new(text);
    feed(&mut session, keys);
    session
}

fn held<H: VimHost>(session: &VimSession<H>) -> bool {
    VimEngine::key_hold(session.engine()).is_some()
}

const ENTRIES: [(&str, Mode, &str); 3] = [
    ("i", Mode::Insert, ""),
    ("R", Mode::Replace, "R"),
    ("gR", Mode::VirtualReplace, "R"),
];

/// The text after typing `typed` at the start of `abcdefgh`.
fn typed_over(typed: &str, replaces: bool) -> String {
    let rest = if replaces { typed.len() } else { 0 };
    format!("{typed}{}\n", &"abcdefgh"[rest..])
}

/// A key that is none of the `<C-x>` keys ends the mode and is typed
/// (insexpand.c `set_ctrl_x_mode()`).
#[test]
fn ctrl_x_types_the_key_after_it() {
    for (enter, mode, replaces) in ENTRIES {
        let s = run("abcdefgh\n", &format!("{enter}<C-x>hello"));
        assert_eq!(s.text(), typed_over("hello", !replaces.is_empty()));
        assert_eq!(s.mode(), mode);
        assert!(!held(&s), "{enter}");
    }
}

/// An unknown key after `<C-g>` is used up (edit.c `ins_ctrl_g()`).
#[test]
fn ctrl_g_uses_up_an_unknown_key() {
    for (enter, mode, replaces) in ENTRIES {
        let s = run("abcdefgh\n", &format!("{enter}<C-g>hello"));
        assert_eq!(s.text(), typed_over("ello", !replaces.is_empty()));
        assert_eq!(s.mode(), mode);
        assert!(!held(&s), "{enter}");
    }
}

/// A key other than `<C-n>`, `<C-g>` and `<C-o>` after `<C-\>` is put back
/// (edit.c `edit()`, `case Ctrl_BSL`). The 0x1C Vim types is left out.
#[test]
fn ctrl_backslash_types_the_key_after_it() {
    for (enter, mode, replaces) in ENTRIES {
        let s = run("abcdefgh\n", &format!("{enter}<C-\\>hello"));
        assert_eq!(s.text(), typed_over("hello", !replaces.is_empty()));
        assert_eq!(s.mode(), mode);
        assert!(!held(&s), "{enter}");
    }
    let s = run("abc\n", "i<C-\\><C-\\>x");
    assert_eq!(s.text(), "xabc\n");
    let s = run("abc\n", "i<C-x><C-\\>x");
    assert_eq!(s.text(), "xabc\n");
}

/// Enter, `<BS>`, an arrow, `<Esc>` and, after `<C-\>`, `<C-o>` run as without the wait.
#[test]
fn other_keys_run_after_the_wait() {
    for wait in ["<C-x>", "<C-\\>"] {
        for (key, text, cursor) in [
            ("<CR>x", "ab\nxcd\n", 4),
            ("<BS>x", "axcd\n", 2),
            ("<Left>x", "axbcd\n", 2),
            ("<C-w>x", "xcd\n", 1),
            ("<C-v>065", "abAcd\n", 3),
            ("<C-k>a:x", "abäxcd\n", 5),
            ("<F5>x", "abxcd\n", 3),
        ] {
            let s = run("abcd\n", &format!("lli{wait}{key}"));
            // `<C-x><C-k>` and `<C-x><C-v>` ask for a completion.
            if wait == "<C-x>" && (key.starts_with("<C-k>") || key.starts_with("<C-v>")) {
                continue;
            }
            assert_eq!((s.text(), s.cursor_offset()), (text, cursor), "{wait}{key}");
            assert_eq!(s.mode(), Mode::Insert, "{wait}{key}");
        }
        let s = run("abcd\n", &format!("lli{wait}<Esc>"));
        assert_eq!((s.mode(), s.cursor_offset()), (Mode::Normal, 1), "{wait}");
    }
    let s = run("abcd\n", "lli<C-\\><C-o>0x");
    assert_eq!((s.text(), s.mode()), ("xabcd\n", Mode::Insert));
}

/// The key after `<C-x>` is mapped as any Insert key; the one after `<C-\>`
/// was read without mapping (edit.c `edit()`, `++no_mapping`).
#[test]
fn mappings_after_the_wait() {
    let mapped = |keys: &str| {
        let mut s = HostSession::new("\n");
        let _ = s.source_config("inoremap h X\ninoremap jk Y\niabbrev foo bar\n");
        feed(&mut s, keys);
        s.text().to_owned()
    };
    assert_eq!(mapped("i<C-x>h"), "X\n");
    assert_eq!(mapped("i<C-x>jk"), "Y\n");
    assert_eq!(mapped("i<C-\\>hh"), "hX\n");
    assert_eq!(mapped("ifoo<C-x> x"), "bar x\n");
    assert_eq!(mapped("ifoo<C-\\> x"), "bar x\n");
}

/// A macro holds the keys as typed, once, and its replay goes on after the
/// key that ended the wait (getchar.c `gotchars()`).
#[test]
fn a_macro_replays_the_wait() {
    for (keys, register, text) in [
        ("<C-x>he", "i\u{18}he\u{1b}", "hhee\n"),
        ("<C-g>he", "i\u{7}he\u{1b}", "ee\n"),
        ("<C-\\>he", "i<C-\\>he\u{1b}", "hhee\n"),
        ("<C-g><F5>he", "i\u{7}<F5>he\u{1b}", "hhee\n"),
        ("<C-x><C-z>he", "i\u{18}\u{1a}he\u{1b}", "hhee\n"),
    ] {
        let s = run("\n", &format!("qai{keys}<Esc>q@a"));
        let a = RegisterName::new('a').unwrap();
        let held = s.engine().state().registers().get(a).unwrap();
        assert_eq!(held.text(), register, "{keys}");
        assert_eq!((s.text(), s.mode()), (text, Mode::Normal), "{keys}");
    }
}

/// `.` and a count type the text, without the `<C-x>` (Vim's redo buffer
/// holds what was inserted), and the Insert is one undo step.
#[test]
fn dot_count_and_undo_after_the_wait() {
    for wait in ["<C-x>", "<C-\\>", "<C-g><F5>"] {
        let s = run("\n", &format!("3i{wait}ab<Esc>"));
        assert_eq!(s.text(), "ababab\n", "{wait}");
        let mut s = run("\n", &format!("ia{wait}b<Esc>"));
        assert_eq!(s.engine().state().last_insert_strokes().len(), 2, "{wait}");
        feed(&mut s, ".");
        assert_eq!(s.text(), "aabb\n", "{wait}");
        feed(&mut s, "u");
        assert_eq!(s.text(), "ab\n", "{wait}");
        feed(&mut s, "u");
        assert_eq!(s.text(), "\n", "{wait}");
    }
}

/// A completion that inserted nothing is not asked for again by `.`.
#[test]
fn dot_asks_for_no_completion() {
    for ask in ["<C-n>", "<C-x><C-n>", "<C-x><C-l>"] {
        let mut s = run("\n", &format!("i{ask}ab<Esc>"));
        let dot = parse_keys_from_string(".")[0];
        let result = s.process_key_host(dot);
        assert!(result.host_requests.is_empty(), "{ask}");
        assert_eq!(s.text(), "aabb\n", "{ask}");
    }
}

/// insexpand.c `set_ctrl_x_mode()`: `<C-x>` starts the mode again, `<C-z>`
/// stops it, `<C-r>` inserts a register.
#[test]
fn ctrl_x_keys_without_a_completion_do_not_block() {
    for (keys, text) in [
        ("i<C-x><C-x>ab", "abfoo\n"),
        ("i<C-x><C-z>ab", "abfoo\n"),
        ("i<C-x><C-e>ab", "abfoo\n"),
        ("i<C-x><C-y>ab", "abfoo\n"),
        ("yiwi<C-x><C-r>0ab", "fooabfoo\n"),
    ] {
        let s = run("foo\n", keys);
        assert_eq!((s.text(), s.mode()), (text, Mode::Insert), "{keys}");
        assert!(!held(&s), "{keys}");
    }
}

/// insexpand.c `set_ctrl_x_mode()`: `<C-q>` is `<C-v>`, `<Tab>` and
/// `<S-Tab>` are `<C-i>`. The next key is typed.
#[test]
fn ctrl_x_ctrl_q_and_tab_ask_for_a_completion() {
    for (key, want) in [
        ("<C-q>", CompletionKind::VimCommand),
        ("<Tab>", CompletionKind::IncludePath),
        ("<S-Tab>", CompletionKind::IncludePath),
    ] {
        let mut s = run("foo\n", "i<C-x>");
        let result = s.process_key_host(parse_keys_from_string(key)[0]);
        assert!(
            matches!(
                result.host_requests.as_slice(),
                [HostRequest::RequestCompletion { kind, .. }] if *kind == want
            ),
            "{key}"
        );
        assert!(!held(&s), "{key}");
        feed(&mut s, "x");
        assert_eq!(s.text(), "xfoo\n", "{key}");
    }
}

/// `<C-g><C-j>` and `<C-g><C-k>` are `<C-g>j` and `<C-g>k` (edit.c
/// `ins_ctrl_g()`).
#[test]
fn ctrl_g_ctrl_j_and_ctrl_k_move() {
    let s = run("abc\ndef\n", "li<C-g><C-j>x");
    assert_eq!(s.text(), "abc\ndxef\n");
    let s = run("abc\ndef\n", "jli<C-g><C-k>x");
    assert_eq!(s.text(), "axbc\ndef\n");
}

/// No wait of Insert, Replace, Select or a command line outlasts a key it
/// does not know: the next keys are typed.
#[test]
fn no_wait_outlasts_an_unknown_key() {
    let waits = [
        "<C-x>",
        "<C-g>",
        "<C-\\>",
        "<C-r>",
        "<C-r><C-r>",
        "<C-r><C-o>",
        "<C-r><C-p>",
        "<C-k>",
        "<C-k>a",
        "<C-v>",
    ];
    for (enter, mode, _) in ENTRIES {
        for wait in waits {
            for key in ["<F5>", "<Insert>", "<PageUp>", "<C-F1>"] {
                // These run as Insert keys after `<C-x>` and `<C-\>`.
                if matches!(wait, "<C-x>" | "<C-\\>") && matches!(key, "<Insert>" | "<PageUp>") {
                    continue;
                }
                let keys = format!("{enter}{wait}{key}");
                let mut s = run("12345678\n", &keys);
                assert!(!held(&s), "{keys}");
                feed(&mut s, "xyz");
                assert!(s.text().starts_with("xyz"), "{keys}: {}", s.text());
                assert_eq!(s.mode(), mode, "{keys}");
            }
        }
    }
    let s = run("abc def\n", "ve<C-g><C-\\>hello");
    assert_eq!((s.text(), s.mode()), ("hello def\n", Mode::Insert));
    for wait in ["<C-\\>", "<C-r><F5>", "<C-r><Left>", "<C-r><C-r><F5>"] {
        let s = run("abc\n", &format!(":{wait}hello"));
        assert_eq!(s.engine().state().command_line().input(), "hello", "{wait}");
    }
}
