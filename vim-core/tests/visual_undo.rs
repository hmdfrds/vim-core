//! `g-` and `g+` in Visual keep Visual on: undo.c `u_undo_end()` pulls its
//! start into the text (misc2.c `check_pos()`), and `u_undoredo()` the cursor
//! (`check_cursor()`). Both can be on the end of a line then.

use vim_core::execution::{parse_keys_from_string, HostSession};
use vim_core::primitives::Mode;

fn run(text: &str, keys: &str) -> HostSession {
    let mut session = HostSession::new(text).with_auto_handle_defaults(true);
    for key in parse_keys_from_string(keys) {
        let _ = session.process_key_host(key);
    }
    session
}

#[test]
fn undo_in_visual_pulls_the_area_into_the_text() {
    for (text, keys, expected) in [
        // The start and the cursor are after the last character.
        ("one\ntwo", "Aabc<Esc>vg-l<Esc>x", "on\ntwo"),
        ("one\ntwo", "Aabc<Esc>vg-lohd", "ontwo"),
        ("one\ntwo", "Aabc<Esc>vg-d", "onetwo"),
        ("one\ntwo", "jAabc<Esc>vg-l<Esc>x", "one\ntw"),
        ("one\ntwo", "jAabc<Esc>vg-hd", "one\ntw"),
        ("äö\nü", "Aéé<Esc>vg-hd", "äü"),
        // The line of the start is gone: the same column of the last line.
        ("one\ntwo", "joabcdef<Esc>hhvg-d", "one\n"),
        ("one\ntwo", "joabcdef<Esc>02lvg-od<Esc>", "one\n"),
        ("one\ntwo", "joabcdef<Esc>Vg-d", "one"),
        // The start keeps its line and column, not its offset.
        ("one\ntwo\nthree", "xjj0vkg-d", "hree"),
        ("one\ntwo\nthree", "Oabc<Esc>jj$vg-d", "ee"),
        // Redo.
        ("one\ntwo", "3xg-$vg+d", "two"),
        ("one\ntwo", "jddg-j$vg+d", ""),
        // `<Cmd>` keeps Visual on too.
        (
            "one\ntwo",
            ":xnoremap q <lt>Cmd>undo<lt>CR><CR>Aabc<Esc>vqd",
            "onetwo",
        ),
    ] {
        let session = run(text, keys);
        assert_eq!(session.text(), expected, "{keys} on {text:?}");
    }
}

#[test]
fn undo_keeps_visual_on() {
    for keys in ["Aabc<Esc>vg-", "Aabc<Esc>vg-l", "xg-vg+"] {
        assert!(matches!(run("one", keys).mode(), Mode::Visual(_)), "{keys}");
    }
}

#[test]
fn undo_in_visual_with_several_cursors_stays_in_the_text() {
    for (keys, expected) in [("Aabc<Esc>vg-ld", "onetwo"), ("Aabc<Esc>Vg-d", "")] {
        let mut session = HostSession::new("one\ntwo").with_auto_handle_defaults(true);
        session.add_cursor(4).unwrap();
        for key in parse_keys_from_string(keys) {
            let _ = session.process_key_host(key);
        }
        assert_eq!(session.text(), expected, "{keys}");
    }
}
