//! `<C-\><C-n>` and `<C-\><C-g>` leave Insert, Replace and Virtual Replace
//! as `<Esc>` with no count rounds (edit.c `edit()`: `count = 0; goto
//! doESCkey;`).

use vim_core::execution::{parse_keys_from_string, HostSession};
use vim_core::primitives::Mode;

const EXITS: [&str; 2] = ["<C-\\><C-n>", "<C-\\><C-g>"];

fn run(text: &str, keys: &str) -> HostSession {
    let mut session = HostSession::new(text);
    for key in parse_keys_from_string(keys) {
        let _ = session.process_key_host(key);
    }
    session
}

/// The text, cursor and mode after `keys`, whose `@` is each exit, on
/// `foo bar` from its blank.
fn check(keys: &str, text: &str, cursor: usize, mode: Mode) {
    for exit in EXITS {
        let keys = format!("3l{}", keys.replace('@', exit));
        let s = run("foo bar\n", &keys);
        assert_eq!(s.text(), format!("{text}\n"), "{keys}");
        assert_eq!((s.cursor_offset(), s.mode()), (cursor, mode), "{keys}");
    }
}

/// edit.c `ins_esc()`: `--curwin->w_cursor.col`.
#[test]
fn the_cursor_steps_left() {
    check("ihe@", "foohe bar", 4, Mode::Normal);
    check("Rhe@", "foohear", 4, Mode::Normal);
    check("gRhe@", "foohear", 4, Mode::Normal);
    check("i@", "foo bar", 2, Mode::Normal);
}

/// The insert is an undo step of its own (undo.c `u_sync()`, at the first
/// key typed in Normal mode).
#[test]
fn the_undo_step_ends() {
    for enter in ["i", "R", "gR"] {
        check(&format!("{enter}he@u"), "foo bar", 3, Mode::Normal);
    }
    check("ihe@xu", "foohe bar", 4, Mode::Normal);
    check("ihe@xuu", "foo bar", 3, Mode::Normal);
}

/// edit.c `ins_esc()`: `--*count > 0` is false for a count of 0. The redo
/// buffer keeps the count typed (normal.c `prep_redo()`).
#[test]
fn a_count_types_the_text_once() {
    check("3ihe@", "foohe bar", 4, Mode::Normal);
    check("3Rhe@", "foohear", 4, Mode::Normal);
    check("3ihe@.", "foohhehehee bar", 9, Mode::Normal);
}

/// edit.c `ins_esc()`: `AppendToRedobuff(ESC_STR)` and `b_last_insert`.
#[test]
fn dot_and_marks_know_the_insert() {
    check("ihe@.", "foohhee bar", 5, Mode::Normal);
    check("Rhe@.", "foohher", 5, Mode::Normal);
    check("ihe@0`^", "foohe bar", 5, Mode::Normal);
    check("ihe@0gix<Esc>", "foohex bar", 5, Mode::Normal);
}

/// ops.c `op_insert()` copies the text to the other lines after `edit()`.
#[test]
fn a_block_insert_is_copied() {
    for exit in EXITS {
        for (keys, text) in [
            ("I", "hefoo\nhebar\n"),
            ("3I", "hefoo\nhebar\n"),
            ("A", "fheoo\nbhear\n"),
            ("c", "heoo\nhear\n"),
        ] {
            let s = run("foo\nbar\n", &format!("<C-v>j{keys}he{exit}"));
            assert_eq!((s.text(), s.cursor_offset()), (text, 0), "{keys}{exit}");
        }
    }
}

/// edit.c `edit()`: `doESCkey` is after `echeck_abbr(ESC + ABBR_OFF)`.
#[test]
fn an_abbreviation_is_not_expanded() {
    for exit in EXITS {
        let s = run("\n", &format!(":iab foo bar<CR>ifoo{exit}"));
        assert_eq!((s.text(), s.mode()), ("foo\n", Mode::Normal), "{exit}");
    }
}

#[test]
fn a_mapping_and_a_macro_leave_insert() {
    for exit in ["<lt>C-\\><lt>C-n>", "<lt>C-\\><lt>C-g>"] {
        let map = format!(":inoremap jk {exit}<CR>");
        for (keys, text, cursor) in [
            ("3ihejk", "foohe bar\n", 4),
            ("ihejku", "foo bar\n", 3),
            ("ihejk.", "foohhee bar\n", 5),
        ] {
            let s = run("foo bar\n", &format!("{map}3l{keys}"));
            assert_eq!((s.text(), s.cursor_offset()), (text, cursor), "{keys}");
            assert_eq!(s.mode(), Mode::Normal, "{keys}");
        }
    }
    for exit in EXITS {
        let s = run("foo bar\n", &format!("qaihe{exit}q$@a"));
        assert_eq!((s.text(), s.mode()), ("hefoo baher\n", Mode::Normal));
    }
}

/// normal.c `nv_normal()`: `restart_edit = 0`, so the `<C-o>` is over and
/// the cursor stays.
#[test]
fn it_ends_a_ctrl_o() {
    for before in ["", "d", "v"] {
        let keys = format!("3lihe<C-o>{before}<C-\\><C-n>");
        let s = run("foo bar\n", &keys);
        assert_eq!((s.mode(), s.cursor_offset()), (Mode::Normal, 5), "{keys}");
        assert_eq!(s.engine().key_hold(), None, "{keys}");
        let s = run("foo bar\n", &format!("{keys}x"));
        assert_eq!((s.text(), s.mode()), ("foohebar\n", Mode::Normal), "{keys}");
        let s = run("foo bar\n", &format!("{keys}xu"));
        assert_eq!(s.text(), "foohe bar\n", "{keys}");
        let s = run("foo bar\n", &format!("{keys}u"));
        assert_eq!(s.text(), "foo bar\n", "{keys}");
        let s = run("foo bar\n", &format!("{keys}."));
        assert_eq!(
            (s.text(), s.mode()),
            ("foohehe bar\n", Mode::Normal),
            "{keys}"
        );
    }
    // edit.c `ins_esc()` at the `<C-o>`: `b_last_insert`.
    let s = run("foo bar\n", "3lihe<C-o><C-\\><C-n>0gix");
    assert_eq!(s.text(), "foohex bar\n");
    let s = run("foo bar\n", "Ahe<C-o><C-\\><C-n>");
    assert_eq!((s.mode(), s.cursor_offset()), (Mode::Normal, 8));
}
