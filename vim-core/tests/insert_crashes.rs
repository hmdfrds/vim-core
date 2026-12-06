//! Key sequences from Insert mode that used to panic, each with what Vim
//! does instead.

use vim_core::execution::{parse_keys_from_string, HostSession};
use vim_core::primitives::Mode;

fn run(text: &str, config: &str, keys: &str) -> HostSession {
    let mut session = HostSession::new(text);
    if !config.is_empty() {
        let _ = session.source_config(config);
    }
    for key in parse_keys_from_string(keys) {
        let _ = session.process_key_host(key);
    }
    session
}

/// `<C-o>v` starts Visual mode and Insert restarts only once Visual ends
/// (Vim normal.c `normal_end()`: `restart_edit` waits for `!VIsual_active`).
#[test]
fn ctrl_o_v_stays_in_visual_until_it_ends() {
    let session = run("abc def\n", "", "a<C-o>vl");
    assert_eq!(
        session.mode(),
        Mode::Visual(vim_core::primitives::VisualType::Char)
    );
    let session = run("abc def\n", "", "a<C-o>vl<Esc>");
    assert_eq!(session.mode(), Mode::Insert);
    assert_eq!(session.selection_raw(), None);
    let session = run("abc def\n", "", "R<C-o>vl<Esc>");
    assert_eq!(session.mode(), Mode::Replace);
}

/// An operator ends the Visual mode `<C-o>v` started, then Insert restarts.
#[test]
fn ctrl_o_v_operator_returns_to_insert() {
    let session = run("abc def\n", "", "a<C-o>vld");
    assert_eq!(session.mode(), Mode::Insert);
    assert_eq!(session.text(), "a def\n");
}

/// `<C-o>v` and a motion after it left a selection behind that the next
/// motion read past the end of the text.
#[test]
fn motions_after_ctrl_o_v_do_not_panic() {
    for (text, keys) in [
        ("abc", "A<C-o>v<Esc>x<Right>x<End>"),
        ("\n", "jA<C-o><C-v><BS><Right>"),
        ("abc", "$a<C-o>v<Esc><Del><BS>"),
        ("abc", "Axy<C-o>vl<Right><BS><Right>"),
        ("a\n", "Gi<C-o>v<Esc>dk<Left>"),
        ("abc def\n", "R<C-o><C-v>w<C-u><C-g>u<Left>"),
    ] {
        let session = run(text, "", keys);
        assert!(session.cursor_offset() <= session.text().len(), "{keys}");
    }
}

/// A key that names no register ends the `<C-r>` wait (Vim edit.c
/// `ins_reg()` beeps and goes on), so the next key is typed.
#[test]
fn ctrl_r_ends_on_a_key_that_names_no_register() {
    for bad in ["<Left>", "<F5>", "<C-z>", "<Del>"] {
        let session = run("abc\n", "", &format!("a<C-r>{bad}x"));
        assert_eq!(session.text(), "axbc\n", "{bad}");
        assert_eq!(session.mode(), Mode::Insert, "{bad}");
    }
}

/// A delete back past where Insert started moves that start with it (Vim
/// edit.c `ins_bs()`: "If deleted before the insertion point, adjust it"),
/// so a later `<C-u>` stops at a character boundary.
#[test]
fn ctrl_u_after_deleting_before_the_insert_start() {
    let session = run("abc def\n", "", "a<C-u>éx<C-u>");
    assert_eq!(session.text(), "bc def\n");
    assert_eq!(session.cursor_offset(), 0);
    let rhs = "%<C-u><C-k><S-Left><C-o>s.uSV%";
    let session = run("abc def\nghi jkl\n", "", &format!("a<C-r>{rhs}{rhs}"));
    assert!(session.text().is_char_boundary(session.cursor_offset()));
}

/// An Insert command waiting for its argument does not complete from a key
/// that `:normal` runs in Normal mode.
#[test]
fn insert_argument_wait_ends_with_insert_mode() {
    for wait in [
        "<C-r>",
        "<C-r><C-r>",
        "<C-k>",
        "<C-k>a",
        "<C-v>",
        "<C-g>",
        "<C-x>",
    ] {
        let session = run(
            "abc def\nghi\n",
            "inoremap <F3> <Cmd>normal! v<CR>",
            &format!("a{wait}<F3>x"),
        );
        assert!(session.text().len() <= "abc def\nghi\n".len(), "{wait}");
    }
}
