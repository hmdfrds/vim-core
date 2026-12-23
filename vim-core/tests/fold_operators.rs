//! Operators that start on the line shown for a closed fold.

use vim_core::execution::{parse_keys_from_string, HostSession};
use vim_core::primitives::LineNumber;

const FUNC: &str = "extends Node\n\nfunc a():\n\tvar x = 1\n\tvar y = 2\n\nfunc b():\n\tpass";

/// The text after `keys` from the last character of `func a():`, which
/// shows a fold over the two or three lines below.
fn after(keys: &str, last_hidden: usize) -> String {
    let mut s = HostSession::new(FUNC);
    s.set_fold_state(vec![(LineNumber::new(3), LineNumber::new(last_hidden))]);
    s.set_cursor_offset(FUNC.find(":\n").unwrap());
    for key in parse_keys_from_string(keys) {
        let _ = s.process_key_host(key);
    }
    s.text().to_owned()
}

#[test]
fn a_word_operator_leaves_the_hidden_lines() {
    for last_hidden in [4, 5] {
        for (keys, line) in [
            ("de", "func a()"),
            ("dE", "func a()"),
            ("dw", "func a()"),
            ("dW", "func a()"),
            ("d3w", "func a()"),
            ("3dw", "func a()"),
            ("d3e", "func a()"),
            ("c3wZ<Esc>", "func a()Z"),
            ("cwZ<Esc>", "func a()Z"),
            ("ceZ<Esc>", "func a()Z"),
            ("0gU9w", "FUNC A():"),
            ("0g~9E", "FUNC A():"),
            ("0d2wd9w", ""),
            ("daw", "func a"),
            ("d3aw", "func a"),
            ("ciwZ<Esc>", "func aZ"),
            ("J", "func a():"),
            ("3J", "func a():"),
            ("gJ", "func a():"),
            (">3w", "    func a():"),
            // A yank changes nothing, and `P` shows what it took.
            ("y3w$p", "func a()::"),
        ] {
            let want = FUNC.replacen("func a():", line, 1);
            assert_eq!(after(keys, last_hidden), want, "{keys} {last_hidden}");
        }
    }
}

/// `.` after an operator that stopped, and the next line below the fold.
#[test]
fn the_text_below_the_fold_stays_too() {
    let want = FUNC.replacen("func a():", "func ", 1);
    assert_eq!(after("d3whh3.", 5), want);
}

/// Without an operator `w` and `e` go over the hidden lines.
#[test]
fn only_an_operator_stops() {
    let below = FUNC.replacen("func b", "unc b", 1);
    assert_eq!(after("wx", 5), below);
    assert_eq!(after("ex", 5), FUNC.replacen("func b", "fun b", 1));
}
