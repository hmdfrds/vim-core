//! Text objects at the end of a line, as Vim's textobject.c has them, with
//! what ops.c makes of the range. The words follow `current_word()`.

use vim_core::execution::{parse_keys_from_string, HostSession};
use vim_core::primitives::{LineNumber, RegisterName};

fn press(s: &mut HostSession, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = s.process_key_host(key);
    }
}

fn session(text: &str, cursor: usize, keys: &str) -> HostSession {
    let mut s = HostSession::new(text);
    s.set_cursor_offset(cursor);
    press(&mut s, keys);
    s
}

fn after(text: &str, cursor: usize, keys: &str) -> String {
    session(text, cursor, keys).text().to_owned()
}

fn register(s: &HostSession) -> String {
    let registers = s.engine().state().registers();
    let register = registers.get(RegisterName::new('"').unwrap());
    register.map_or_else(String::new, |r| r.text().to_string())
}

/// `fwd_word(1, bigword, TRUE)` stops on the NUL of the line, and
/// `curwin->w_cursor.col > 0` keeps the indent.
#[test]
fn an_object_on_a_line_keeps_its_line_break() {
    for (line, col, keys, want) in [
        ("\tvar a = 1", 9, "daw", "\tvar a ="),
        ("\tvar a = 1", 9, "daW", "\tvar a ="),
        ("\tvar a = 1", 9, "caw7<Esc>", "\tvar a =7"),
        ("\tvar a = 1   ", 9, "daw", "\tvar a = "),
        ("\tvar a = 1   ", 11, "diw", "\tvar a = 1"),
        ("\tvar a = 1   ", 11, "viwd", "\tvar a = 1"),
        ("\tvar a = 1   ", 9, "vawd", "\tvar a = "),
        ("\tvar a = 1   ", 11, "ciw7<Esc>", "\tvar a = 17"),
        ("\tvar a = 1   ", 11, "ciW7<Esc>", "\tvar a = 17"),
        ("\tvar a = 1 \t", 7, "d2aw", "\tvar a "),
        ("\tfoo", 1, "daw", "\t"),
        ("\tfoo", 1, "caw7<Esc>", "\t7"),
        ("\tfoo", 0, "diw", "foo"),
        ("    ", 2, "diw", ""),
        ("\t\t", 1, "ciw7<Esc>", "7"),
        ("", 0, "diw", ""),
        ("", 0, "ciw7<Esc>", "7"),
        ("", 0, "ciW7<Esc>", "7"),
        ("a €", 2, "daw", "a"),
        ("a €  ", 2, "ciw7<Esc>", "a 7  "),
    ] {
        for (above, below) in [("", "\n\tvar b"), ("\tx\n", "\n\tvar b\n"), ("x \n", "\n")] {
            let text = format!("{above}{line}{below}");
            // A text that is one line break is two empty lines.
            if text == "\n" {
                continue;
            }
            assert_eq!(
                after(&text, above.len() + col, keys),
                format!("{above}{want}{below}"),
                "{keys} on {text:?}"
            );
        }
    }
}

#[test]
fn a_yank_takes_the_blank_before_the_last_word() {
    let s = session("\tvar a = 1\n\tvar b = 2", 9, "yaw");
    assert_eq!((register(&s).as_str(), s.cursor_offset()), (" 1", 8));
}

/// `end_word()` goes on to the next line, `aw` on blanks wants a word.
#[test]
fn white_space_takes_the_word_on_the_next_line() {
    let text = "a  \n\tb c";
    assert_eq!(after(text, 2, "daw"), "a c");
    assert_eq!(after("a \n\nb", 1, "daw"), "a\nb");
    assert_eq!(after("a\n\nb c", 2, "caw7<Esc>"), "a\n7 c");
    assert_eq!(register(&session("a\n\nb c", 2, "yaw")), "\nb");
}

/// `current_word()` fails where no word is left, and the cursor stays where
/// it got to.
#[test]
fn no_word_after_the_white_space_does_nothing() {
    for (text, cursor, keys, want) in [
        ("a  ", 1, "daw", 2),
        ("a  \n", 1, "daw", 2),
        ("a  \n", 1, "caw", 2),
        ("a\n\n", 2, "daw", 2),
        ("a b\nc dd\n", 0, "d9aw", 7),
        ("a b\nc dd\n", 0, "y9iw", 7),
    ] {
        let s = session(text, cursor, keys);
        assert_eq!(
            (s.text(), s.cursor_offset()),
            (text, want),
            "{keys} on {text:?}"
        );
        assert!(s.engine().mode().is_normal(), "{keys} on {text:?}");
    }
}

/// A line end is no object: `incl()` steps over it.
#[test]
fn a_count_goes_over_a_line_end() {
    for (text, cursor, keys, want) in [
        ("a b c\nd e", 4, "d3iw", "a b e"),
        ("a b\nc d", 2, "d2aw", "a d"),
        ("x a\nb c", 2, "c2iw7<Esc>", "x 7 c"),
        // ops.c `op_delete()`: only blanks are left, so whole lines go.
        ("a\nb\nc", 0, "d2iw", "c"),
        ("\ta\nb  \nc", 1, "d2aw", "c"),
        // `do_pending_operator()`: an exclusive end in column 0.
        ("a\n\nb", 0, "d2iw", "b"),
        ("a\n\nb", 0, "c2iw7<Esc>", "7\nb"),
        ("x a\n\nb", 2, "d2iw", "x \nb"),
    ] {
        assert_eq!(after(text, cursor, keys), want, "{keys} on {text:?}");
    }
}

#[test]
fn other_operators_and_a_repeat_stay_on_the_line() {
    let text = "\tab cd  \n\tef gh  \n\tij";
    assert_eq!(after(text, 4, "gUaw"), text.replace("cd", "CD"));
    assert_eq!(after(text, 6, "gUiw"), text);
    assert_eq!(
        after("ab  \n\tef", 2, ":set noexpandtab<CR>>iw"),
        "\tab  \n\tef"
    );
    assert_eq!(after("a b\nc d\ne", 2, "dawj$."), "a\nc\ne");
    assert_eq!(after("a  \nb  \nc", 1, "ciw7<Esc>j."), "a7\nb7\nc");
    assert_eq!(after("  \n\n  \nc", 0, "ciw7<Esc>j.j."), "7\n7\n7\nc");
    assert_eq!(after("  \n  \nc", 0, "qaciw7<Esc>jq@a"), "7\n7\nc");
    assert_eq!(after("a b\nc", 2, "dawu"), "a b\nc");
}

/// ops.c `do_pending_operator()`: `v` toggles `inclusive`, `V` takes lines.
#[test]
fn a_forced_type_changes_the_range() {
    for (text, cursor, keys, want) in [
        ("ab cd\nx", 0, "dviw", "b cd\nx"),
        ("ab cd\nx", 3, "dvaw", "abd\nx"),
        ("ab cd\nx", 3, "dViw", "x"),
        ("ab cd\nx", 3, "cVaw7<Esc>", "7\nx"),
        ("a\nb\nc", 0, "dv2iw", "b\nc"),
        ("a\n\nb\nc", 0, "dV2iw", "c"),
        ("a b\nc", 0, "dviw", "a b\nc"),
        ("a b\nc", 0, ":set noexpandtab<CR>>viw", "\ta b\nc"),
    ] {
        assert_eq!(after(text, cursor, keys), want, "{keys} on {text:?}");
    }
}

/// `fwd_word()` fails on an empty last line and Vim's `decl()` then goes to
/// the line above. That would join the two, so it is left out.
#[test]
fn an_empty_last_line_leaves_the_line_above() {
    for text in ["ab\n", "ab\n\n", "ab \n"] {
        let at = text.len() - usize::from(text.ends_with("\n\n"));
        for (keys, line) in [("diw", ""), ("ciw7<Esc>", "7"), ("daw", ""), ("yiw", "")] {
            let mut want = text.to_owned();
            want.insert_str(at, line);
            assert_eq!(after(text, at, keys), want, "{keys} on {text:?}");
        }
    }
    assert_eq!(after("", 0, "ciw7<Esc>"), "7");
}

/// `VIsual` and the cursor after `keys`.
fn selected(text: &str, cursor: usize, keys: &str) -> (usize, usize) {
    let s = session(text, cursor, keys);
    assert!(s.engine().mode().is_visual(), "{keys} on {text:?}");
    s.selection_raw().unwrap()
}

#[test]
fn a_selection_ends_and_grows_as_in_vim() {
    let text = "\tab  \n\tcd ef\n";
    for (cursor, keys, want) in [
        (4, "viw", (3, 4)),
        (1, "vaw", (1, 4)),
        // Forward from more than one character: `incl()` over the line end.
        (1, "vliw", (1, 4)),
        (1, "v3liw", (1, 6)),
        (1, "v3law", (1, 8)),
        (1, "viwiwiwiw", (1, 8)),
        // Backward: `decl()`, then `bckend_word()` or `bck_word()`.
        (8, "vhiw", (8, 6)),
        (8, "vhaw", (8, 1)),
        (7, "vhiw", (7, 3)),
        (10, "vbiwiw", (10, 3)),
        // `VIsual_mode == 'V'` becomes 'v'.
        (7, "Viw", (7, 8)),
    ] {
        assert_eq!(selected(text, cursor, keys), want, "{keys} from {cursor}");
    }
    assert_eq!(selected("a\n\nb", 2, "viw"), (2, 2));
    assert_eq!(after(text, 7, "Viwd"), "\tab  \n\t ef\n");
    // Not enough words: the cursor stays at the end.
    assert_eq!(selected("ab cd", 0, "v9iw"), (0, 4));
    // A selection can go to the empty line after a final line break.
    assert_eq!(selected("ab cd\n", 0, "v9iw"), (0, 6));
}

/// The head stays on the word, so `r` leaves the blank after it alone.
#[test]
fn an_exclusive_selection_ends_on_the_word() {
    let set = ":set selection=exclusive<CR>";
    assert_eq!(selected("ab cd", 0, &format!("{set}viw")), (0, 1));
    assert_eq!(selected("ab cd", 0, &format!("{set}viwiw")), (0, 2));
    assert_eq!(after("ab cd", 0, &format!("{set}viwrZ")), "ZZ cd");
}

/// The words of a selection are those of `iskeyword`, as for an operator.
#[test]
fn a_selection_uses_iskeyword() {
    let set = ":set iskeyword=@,48-57,_,45<CR>";
    assert_eq!(after("a-b c", 0, &format!("{set}viwd")), " c");
    assert_eq!(after("a-b c-d e", 0, &format!("{set}d3iw")), " e");
}

/// On the line shown for a closed fold the object ends there.
#[test]
fn a_word_object_leaves_hidden_lines() {
    let mut s = HostSession::new("func a:  \n\tb\n\tc\nd");
    s.set_fold_state(vec![(LineNumber::new(1), LineNumber::new(2))]);
    s.set_cursor_offset(8);
    press(&mut s, "daw");
    assert_eq!(s.text(), "func a:\n\tb\n\tc\nd");
}

#[test]
fn a_subword_stays_on_its_line() {
    assert_eq!(after("a_cd\n_b", 2, "diS"), "a_\n_b");
    assert_eq!(after("a_cd\n_b", 2, "daS"), "a\n_b");
    assert_eq!(after("a_cd  \n\tb", 2, "daS"), "a_\n\tb");
}

/// `current_sent()` ends exclusive in column 0 of the next line, and
/// `do_pending_operator()` goes back over the line break.
#[test]
fn a_sentence_inside_a_line_keeps_the_line_break() {
    assert_eq!(after("A. B.\nC. D.", 3, "dis"), "A. \nC. D.");
    assert!(after("A. B.\nC. D.", 3, "das").ends_with("\nC. D."));
    assert_eq!(after("A. B.\n\nC. D.", 3, "dis"), "A. \n\nC. D.");
    assert_eq!(after("A. B.\nC. D.", 3, "cisx<Esc>"), "A. x\nC. D.");
    assert_eq!(after("A.\nC. D.", 0, "dis"), "C. D.");
}
