//! curswant after a motion that leaves the cursor where it is. Vim resets it
//! when `w_set_curswant` is set, which most motions do whether or not they
//! move, and some before they fail.

use vim_core::execution::{parse_keys_from_string, HostSession};
use vim_core::primitives::VimOptions;

/// The line and column the keys end at.
fn at(text: &str, keys: &str) -> (usize, usize) {
    let mut options = VimOptions::default();
    options.set_autoindent(true);
    options.set_tabstop(4);
    let mut s = HostSession::new(text);
    s.set_options(options);
    for key in parse_keys_from_string(keys) {
        let _ = s.process_key_host(key);
    }
    let before = &s.text()[..s.cursor_offset()];
    let line = before.matches('\n').count();
    (line, before.len() - before.rfind('\n').map_or(0, |i| i + 1))
}

/// `$j` leaves the cursor on the `x` with curswant at the line end.
const ONE: &str = "abcdef\nabcdef\nx\nabcdef\n";

#[track_caller]
fn check(text: &str, before: &str, motions: &[&str], after: &str, to: (usize, usize)) {
    for motion in motions {
        let keys = format!("{before}{motion}{after}");
        assert_eq!(at(text, &keys), to, "{keys}");
    }
}

/// edit.c `beginline()`; normal.c `nv_pipe()` (`<Home>`),
/// `nv_g_home_m_cmd()`, "gM", `nv_g_underscore_cmd()`.
#[test]
fn a_line_motion_that_stays_resets_curswant() {
    let motions = ["0", "^", "<Home>", "_", "g0", "g^", "gm", "gM", "g_"];
    check(ONE, "j$j", &motions, "j", (3, 0));
    let motions = ["0", "^", "_", "g0", "gm", "g_"];
    check("abcdef\n\nabcdef", "$j", &motions, "j", (2, 0));
    // The column is the cursor's, not 0.
    assert_eq!(at("abcdef\nabc\nabcdef", "$jg_j"), (2, 2));
}

/// normal.c `nv_csearch()` sets it when the character is found, also where
/// `t` stays before it, and not when it is missing.
#[test]
fn a_find_that_stays_resets_curswant() {
    let text = "abcdefgh\nabxd\nabcdefgh";
    assert_eq!(at(text, "$jTxj"), (2, 3));
    check(ONE, "j$j", &["fx", "tz", "Fz", ";", ","], "j", (3, 5));
}

/// normal.c `nv_wordcmd()`, `nv_bck_word()`, "ge", `nv_brace()`,
/// `nv_findpar()`, "[[" in `nv_brackets()` and `normal_search()` set it
/// before they look, `nv_cursormark()` after the error.
#[test]
fn a_motion_that_sets_curswant_first_resets_it_when_it_fails() {
    let first = "x\nabcdef\n";
    let motions = ["b", "3B", "ge", "gE", "(", "{", "[[", "[]", "N"];
    check(first, "$", &motions, "j", (1, 0));
    let motions = ["w", "W", "e", "E", ")", "}", "]]", "][", "n"];
    check("abcdef\nx", "$j", &motions, "k", (0, 0));
    let motions = [
        "g*",
        "/zz<CR>",
        "?zz<CR>",
        "/zz/;/x<CR>",
        "`b",
        "'b",
        "]'",
        "['",
    ];
    check(ONE, "j$j", &motions, "j", (3, 0));
}

/// `oneleft()`, `oneright()`, `cursor_down()`, `findmatch()` and
/// `nv_bracket_block()` leave it when they fail, as does `*` without a word.
#[test]
fn a_motion_that_fails_keeps_curswant() {
    let motions = [
        "h", "l", "<BS>", "%", "[{", "]}", "[(", "])", "[m", "]m", "[/", "]/",
    ];
    check(ONE, "j$j", &motions, "j", (3, 5));
    check("x\nabcdef", "$", &["-", "k"], "j", (1, 5));
    check(
        "abcdef\nx",
        "$j",
        &["+", "j", "2_", "d2_", "y3_"],
        "k",
        (0, 5),
    );
    check("abcdef\n\nabcdef", "$j", &["*", "#"], "j", (2, 5));
    // nv_g_underscore_cmd() sets MAXCOL before cursor_down() fails.
    assert_eq!(at("abcdef\nabc  ", "j5g_k"), (0, 5));
}

/// The motion's rule holds with an operator, and ops.c
/// `do_pending_operator()` resets curswant for one over nothing.
#[test]
fn an_operator_over_nothing_resets_curswant() {
    let motions = ["d0", "y0", "c0<Esc>", "d^", "dh", "yn", "y`b", "d]]"];
    check(ONE, "j$j", &motions, "j", (3, 0));
    check("x\nabcdef", "$", &["db", "yb", "d[["], "j", (1, 0));
    check(ONE, "j$j", &["dfz", "y%", "d[{"], "j", (3, 5));
}

#[test]
fn a_visual_motion_that_stays_resets_curswant() {
    assert_eq!(at("abcdef\n\nabcdef", "v0j"), (1, 0));
    check(ONE, "jv$j", &["0", "^", "g_", "fz0"], "j", (3, 0));
    // `$` in Visual takes the line break.
    check(ONE, "jv$j", &["fz", "%"], "j", (3, 6));
    assert_eq!(at("abcdef\n\nabcdef", "v$jhj"), (2, 6));
}

/// edit.c `ins_esc()` keeps curswant after it takes an autoindent away; the
/// motion after it does not.
#[test]
fn a_line_motion_after_a_removed_autoindent_resets_curswant() {
    let text = "\t\tx\n\tabcdef\n\tabcdef";
    assert_eq!(at(text, "o<Esc>j"), (2, 5));
    check(text, "o<Esc>", &["0", "^", "g0"], "j", (2, 0));
    check(text, "o<Esc>", &["h", "l"], "j", (2, 5));
}
